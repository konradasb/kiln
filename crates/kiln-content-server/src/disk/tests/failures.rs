//! Tests of disconnects, errors and violations of the protocol.

use proptest::collection::vec;
use proptest::prelude::*;

use super::*;
use crate::gate::LIMIT;

/// Connects a VM to a server that opens its image with this function.
fn connect_with(
    open: impl Fn(&str, &Cancellation) -> Result<Image, SourceError> + Send + Sync + 'static,
) -> SimulatedVm<ServerMessage> {
    let stop = Cancellation::new().unwrap();
    SimulatedVm::connect(move |socket| Server::new(open).serve_connection(socket, &stop))
}

/// Checks that a VM which sends these messages is told this reason, and that the server returns it.
fn check_failure(vm: &SimulatedVm<ServerMessage>, messages: &[&str], reason: &str) {
    for message in messages {
        vm.say(message);
    }
    let mut answer = vm.hear();
    if matches!(answer, ServerMessage::Welcome { .. }) {
        answer = vm.hear();
    }
    let ServerMessage::Failed(failure) = answer else {
        unreachable!("{answer:?} instead of {reason}");
    };
    assert!(failure.message.contains(reason), "{}", failure.message);
    assert!(vm.hear_or_end().is_none());
    let error = vm.end().unwrap_err().to_string();
    assert!(error.contains(reason), "{error}");
}

#[test]
fn a_vm_hears_why_it_gets_no_disk() {
    let vm = connect_with(|name, _| Err(format!("there is no {name}").into()));
    check_failure(&vm, &[HELLO], "there is no debian");
    let vm = connect_with(|_, _| unreachable!());
    check_failure(&vm, &[HELLO], "a function of the server panicked");
}

#[test]
fn a_disconnect_ends_the_opening() {
    let vm = connect_with(|_, cancellation| {
        assert!(cancellation.wait(LIMIT));
        Err("cancelled".into())
    });
    vm.say(HELLO);
    vm.disconnect();
    vm.end().unwrap();
}

#[test]
fn a_violation_of_the_protocol_ends_the_connection() {
    let image = image(2, Numbered::default());
    let later = r#"{"hello":{"versions":[2],"image":"debian"}}"#;
    let want =
        |position: u64, size: u64| format!(r#"{{"want":{{"position":{position},"size":{size}}}}}"#);
    let far = want(4096, u64::MAX - 4095);
    for (messages, reason) in [
        (vec![&*want(0, 4096)], "not `hello`"),
        (vec![later], "does not support version 1"),
        (vec!["hello"], "invalid message"),
        (vec![r#"{"goodbye":{}}"#], "unknown variant"),
        (vec![HELLO, HELLO], "second `hello`"),
        (vec![HELLO, &want(0, 2048)], "2048 bytes at 0 is invalid"),
        (
            vec![HELLO, &want(512, 4096)],
            "4096 bytes at 512 is invalid",
        ),
        (vec![HELLO, &want(0, 0)], "0 bytes at 0 is invalid"),
        (
            vec![HELLO, &want(8192, 4096)],
            "4096 bytes at 8192 is invalid",
        ),
        (vec![HELLO, &far], "at 4096 is invalid"),
        (
            vec![HELLO, r#"{"failed":{"message":"no memory"}}"#],
            "Kiln failed: no memory",
        ),
    ] {
        check_failure(&connect(&image), &messages, reason);
    }
    // The image is still usable.
    let (vm, _) = attach(&image);
    super::want(&vm, 0..2);
    assert_eq!(hear_ready(&vm, 2), [0, 1]);
}

#[test]
fn a_lost_cache_file_ends_all_connections() {
    const REASON: &str = "the host has lost writes to the cache file";
    let (gate, starts) = Gate::new();
    let source = Numbered {
        ready: vec![0],
        gate: Some(gate),
        ..Numbered::default()
    };
    let source = Arc::new(source);
    let image = Image::new(cache(), settings(3), source.clone());
    let image = image.unwrap();
    let [(waiting, _), (idle, _)] = [attach(&image), attach(&image)];
    for vm in [&waiting, &idle] {
        assert_eq!(hear_ready(vm, 1), [0]);
    }
    want(&waiting, 1..2);
    assert_eq!(starts.recv_timeout(LIMIT), Ok(1));
    image.lose_data();
    source.gate.as_ref().unwrap().release(1);
    for vm in [waiting, idle] {
        check_failure(&vm, &[], REASON);
    }
    // The server refuses new VMs, and offers them no file.
    let vm = connect(&image);
    vm.say(HELLO);
    assert!(matches!(vm.hear(), ServerMessage::Failed(_)));
    assert!(vm.end().unwrap_err().to_string().contains(REASON));
}

#[test]
fn a_server_that_stops_reports_no_failure() {
    let stop = Cancellation::new().unwrap();
    let vm = connect_until(&image(2, Numbered::default()), &stop);
    vm.say(HELLO);
    vm.hear();
    stop.cancel();
    vm.end().unwrap();
    assert!(vm.hear_or_end().is_none());
}

#[test]
fn invalid_images_are_refused() {
    let error = |settings: ImageSettings| {
        let cache = cache();
        cache.set_len(2 * PIECE).unwrap();
        let image = Image::new(cache, settings, Arc::new(Numbered::default()));
        image.unwrap_err().to_string()
    };
    let new = ImageSettings::new;
    for (settings, reason) in [
        (
            new(2 * PIECE + 256, PIECE),
            "not a positive multiple of 512",
        ),
        (new(2 * PIECE, 2048), "not a power of two"),
        (new(1 << 40, PIECE), "268435456 pieces"),
        (new(4 * PIECE, PIECE), "8192 bytes, but the disk has 16384"),
        (
            ImageSettings {
                ahead: vec![1, 2],
                ..settings(2)
            },
            "piece 2 cannot be prefetched, because the disk has 2 pieces",
        ),
    ] {
        let error = error(settings);
        assert!(error.contains(reason), "{error}");
    }
}

proptest! {
    #[test]
    fn no_message_causes_a_panic(
        messages in vec(
            prop_oneof![
                (0_u64..10, 0_u64..10).prop_map(|(position, size)| {
                    format!(r#"{{"want":{{"position":{},"size":{}}}}}"#, position * 512, size * 512)
                }),
                (0_u64..4, 0_u64..4).prop_map(|(piece, count)| {
                    let (position, size) = (piece * PIECE, count * PIECE);
                    format!(r#"{{"want":{{"position":{position},"size":{size}}}}}"#)
                }),
                any::<(u64, u64)>().prop_map(|(position, size)| {
                    format!(r#"{{"want":{{"position":{position},"size":{size}}}}}"#)
                }),
                Just(HELLO.to_owned()),
                ".{0,20}",
            ],
            0..12,
        ),
        greets in any::<bool>(),
    ) {
        let vm = connect(&image(3, Numbered::default()));
        if greets {
            vm.say(HELLO);
        }
        for message in messages {
            vm.say(message);
        }
        vm.disconnect();
        while vm.hear_or_end().is_some() {}
        // After a panic, there is no result.
        let _ = vm.end();
    }
}
