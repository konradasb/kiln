//! Tests of the cache file, and of the order of the fetches.

use std::os::unix::fs::FileExt;
use std::sync::mpsc::channel;
use std::thread;

use super::*;
use crate::gate::LIMIT;

#[test]
fn wanted_pieces_are_in_the_cache_file() {
    let image = image(8, Numbered::default());
    let (vm, file) = attach(&image);
    want(&vm, 2..5);
    assert_eq!(hear_ready(&vm, 3), [2, 3, 4]);
    let mut actual = vec![0xff; 8 * 4096];
    file.read_exact_at(&mut actual, 0).unwrap();
    let wanted = [content(2), content(3), content(4)].concat();
    let expected = [vec![0; 2 * 4096], wanted, vec![0; 3 * 4096]].concat();
    assert_eq!(actual, expected);
    assert!(file.write_at(b"changed", 0).is_err());
    // The VM already has the report of this piece.
    want(&vm, 3..4);
    vm.hear_nothing();
    vm.disconnect();
    vm.end().unwrap();
}

#[test]
fn the_last_piece_can_be_short() {
    let settings = ImageSettings::new(4 * PIECE + 512, 4 * PIECE);
    let source = Fetching(|_, _: &_| Ok(vec![1; 512]));
    let image = Image::new(cache(), settings, Arc::new(source)).unwrap();
    let vm = connect(&image);
    vm.say(HELLO);
    vm.hear();
    vm.want(4 * PIECE, 512);
    let expected = Part {
        position: 4 * PIECE,
        size: 512,
    };
    assert_eq!(vm.hear(), ServerMessage::Ready(expected));
}

#[test]
fn vms_share_the_pieces() {
    let (gate, starts) = Gate::new();
    let source = Arc::new(Numbered {
        ready: vec![0, 2, 3, 5],
        gate: Some(gate),
        ..Numbered::default()
    });
    let image = Image::new(cache(), settings(6), Arc::<Numbered>::clone(&source)).unwrap();
    let vms = [attach(&image).0, attach(&image).0];
    for vm in &vms {
        for expected in [0..1, 2..4, 5..6] {
            assert_eq!(vm.hear(), ServerMessage::Ready(part(expected)));
        }
        want(vm, 0..3);
    }
    assert_eq!(starts.recv_timeout(LIMIT).unwrap(), 1);
    source.gate.as_ref().unwrap().release(1);
    for vm in &vms {
        assert_eq!(hear_ready(vm, 1), [1]);
    }
    assert_eq!(hear_ready(&attach(&image).0, 5), [0, 1, 2, 3, 5]);
    assert_eq!(source.fetched.load(Ordering::Relaxed), 1);
}

#[test]
fn wanted_pieces_precede_those_to_prefetch() {
    let (source, starts) = gated();
    let settings = ImageSettings {
        ahead: vec![9, 8, 7],
        read_ahead: 2,
        ..settings(20)
    };
    let image = Image::new(cache(), settings, Arc::<Numbered>::clone(&source)).unwrap();
    let (vm, _) = attach(&image);
    let next = || starts.recv_timeout(LIMIT).unwrap();
    // Only one of the two fetches prefetches.
    assert_eq!(next(), 9);
    want(&vm, 14..15);
    assert_eq!(next(), 14);
    want(&vm, 18..20);
    want(&vm, 7..8);
    want(&vm, 7..8);
    while lock(&source.waited).len() < 4 {
        thread::yield_now();
    }
    let gate = source.gate.as_ref().unwrap();
    // The first of each pair makes room for the second.
    for (finished, started) in [(9, 18), (14, 19), (18, 7), (19, 8), (8, 15), (15, 16)] {
        gate.release(finished);
        assert_eq!(next(), started);
    }
    vm.disconnect();
    vm.end().unwrap();
    assert_eq!(*lock(&source.waited), [14, 18, 19, 7]);
}

#[test]
fn a_piece_that_cannot_be_fetched_is_requested_again() {
    let attempts = AtomicU32::new(0);
    let source = Fetching(move |piece, _: &_| match piece {
        0 => Err("the store is gone".into()),
        _ if attempts.fetch_add(1, Ordering::Relaxed) == 0 => Ok(vec![1]),
        _ => Ok(content(piece)),
    });
    let settings = ImageSettings {
        ahead: vec![0],
        ..settings(3)
    };
    let image = Image::new(cache(), settings, Arc::new(source)).unwrap();
    let ((vm, _), (other, _)) = (attach(&image), attach(&image));
    want(&vm, 1..2);
    let expected = ServerMessage::Unavailable {
        position: PIECE,
        size: PIECE,
        message: "piece 1: the content has 1 bytes instead of 4096".to_owned(),
    };
    assert_eq!(vm.hear(), expected);
    // The other VM does not wait for the piece. A failed prefetch is not reported.
    other.hear_nothing();
    want(&vm, 1..2);
    assert_eq!(hear_ready(&vm, 1), [1]);
}

#[test]
fn a_panic_makes_only_its_piece_unavailable() {
    let source = Fetching(|piece, _: &_| {
        assert_ne!(piece, 1);
        Ok(content(piece))
    });
    let (vm, _) = attach(&image(3, source));
    want(&vm, 1..2);
    let answer = vm.hear();
    assert!(
        matches!(&answer, ServerMessage::Unavailable { message, .. } if message.contains("panic")),
        "{answer:?}"
    );
    want(&vm, 2..3);
    assert_eq!(hear_ready(&vm, 1), [2]);
}

#[test]
fn fetches_end_with_the_last_vm() {
    let (cancelled, cancellations) = channel();
    let (started, starts) = channel();
    let (gate, held) = Gate::new();
    let gate = Arc::new(gate);
    let (source_gate, attempts) = (Arc::clone(&gate), AtomicU32::new(0));
    // The first two fetches do not return at once after their cancellation.
    let source = Fetching(move |piece, cancellation: &Cancellation| {
        if attempts.fetch_add(1, Ordering::Relaxed) >= 2 {
            return Ok(content(piece));
        }
        started.send(piece)?;
        assert!(cancellation.wait(LIMIT));
        cancelled.send(piece)?;
        source_gate.pass(piece, &Cancellation::new()?)?;
        Err("cancelled".into())
    });
    let settings = ImageSettings {
        ahead: vec![2],
        ..settings(3)
    };
    let image = Image::new(cache(), settings, Arc::new(source)).unwrap();
    let ((first, _), (second, _)) = (attach(&image), attach(&image));
    want(&first, 0..1);
    for _ in 0..2 {
        starts.recv_timeout(LIMIT).unwrap();
    }
    first.disconnect();
    first.end().unwrap();
    assert!(cancellations.try_recv().is_err());
    second.disconnect();
    second.end().unwrap();
    for _ in 0..2 {
        cancellations.recv_timeout(LIMIT).unwrap();
        held.recv_timeout(LIMIT).unwrap();
    }
    // The next VM arrives while the cancelled fetches have not returned.
    let (third, _) = attach(&image);
    want(&third, 0..1);
    third.hear_nothing();
    gate.release(0);
    gate.release(2);
    assert_eq!(hear_ready(&third, 2), [0, 2]);
    third.disconnect();
    third.end().unwrap();
}
