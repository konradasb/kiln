//! A test of the start of a ring server in a process with several threads. The permission applies
//! to the whole process, so this must be the only test in this file.
#![cfg(target_os = "linux")]
#![expect(unsafe_code, reason = "only the program can allow forks")]

use std::sync::mpsc::channel;
use std::thread;

use kiln_block::{RingSupply, SocketTypes};

#[test]
fn a_ring_server_does_not_start_beside_other_threads_without_a_permission() {
    let (end, waiting) = channel::<()>();
    let other = thread::spawn(move || waiting.recv());
    let error = RingSupply::with_server(SocketTypes::Messages).unwrap_err();
    assert!(error.to_string().contains("several threads"), "{error}");
    // SAFETY: the allocator of the tests supports forks, and there is no logger.
    unsafe { kiln_fork::allow_forks_with_threads() };
    RingSupply::with_server(SocketTypes::Messages).unwrap();
    drop(end);
    other.join().unwrap().unwrap_err();
}
