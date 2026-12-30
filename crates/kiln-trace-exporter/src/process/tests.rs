//! Tests of the socket between the senders and the exporter.

use std::thread;

use kiln_trace::MAX_RECORD_SIZE;
use rustix::io::write;

use super::*;

/// The time limit for an event that must occur.
const LIMIT: Duration = Duration::from_secs(30);

#[test]
fn packets_keep_their_boundaries_until_the_last_sender_ends() {
    let (sender, mut source) = system::connect().unwrap();
    let mut packet = [0; MAX_RECORD_SIZE];
    let moment = Some(Duration::from_millis(1));
    assert_eq!(source.receive(&mut packet, moment), Received::Nothing);
    for size in [MAX_RECORD_SIZE, 1] {
        assert_eq!(write(&sender.socket, &vec![b'x'; size]).unwrap(), size);
    }
    // A forked VM has copies of the files.
    let copies: Vec<_> = sender
        .files()
        .map(|file| file.try_clone().unwrap())
        .collect();
    drop(sender);
    assert!(!source.wait_for_end(Duration::from_millis(1)));
    drop(copies);
    // The end does not hide the packets, nor the packets the end.
    assert!(source.wait_for_end(LIMIT));
    for size in [MAX_RECORD_SIZE, 1] {
        assert_eq!(source.receive(&mut packet, None), Received::Packet(size));
    }
    assert_eq!(source.receive(&mut packet, None), Received::End);
}

#[test]
fn the_end_of_the_last_sender_ends_a_wait() {
    for is_waiting_for_packets in [true, false] {
        let (sender, mut source) = system::connect().unwrap();
        let waiting = thread::spawn(move || {
            if is_waiting_for_packets {
                source.receive(&mut [0; 16], Some(LIMIT)) == Received::End
            } else {
                source.wait_for_end(LIMIT)
            }
        });
        // The thread is probably waiting by then. The result does not depend on this.
        thread::sleep(Duration::from_millis(50));
        drop(sender);
        assert!(waiting.join().unwrap());
    }
}

#[test]
fn a_full_socket_refuses_a_packet_at_once() {
    let (sender, _receiver) = system::connect().unwrap();
    let packets = (0..10_000).map(|_| write(&sender.socket, &[b'x'; 500]));
    let accepted = packets.take_while(Result::is_ok).count();
    // Linux accepts 167 packets of this size with its default limit, which an administrator can
    // change.
    assert!((100..10_000).contains(&accepted), "{accepted}");
}
