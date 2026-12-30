use std::io::{ErrorKind, PipeReader, Read, Write, pipe};
use std::os::fd::AsRawFd;
use std::sync::{Mutex, PoisonError};

use super::*;
use crate::fork;

/// The time limit for a message that must arrive.
const LONG: Duration = Duration::from_secs(10);

/// Only one channel can be prepared at a time.
static PREPARATION: Mutex<()> = Mutex::new(());

/// Forks a process that receives rights, and sends the result of `child` through the pipe.
fn fork_with(child: impl FnOnce(RightReceiver) -> u8) -> (RightSender, PipeReader) {
    let _alone = PREPARATION.lock().unwrap_or_else(PoisonError::into_inner);
    fork_alone_with(child)
}

/// Forks like [`fork_with`], in a process without other threads. The lock would never be released
/// there.
fn fork_alone_with(child: impl FnOnce(RightReceiver) -> u8) -> (RightSender, PipeReader) {
    let (reader, mut writer) = pipe().unwrap();
    let handover = Handover::begin().unwrap();
    let kept = [writer.as_raw_fd()];
    // SAFETY: the child uses only the pipe, and the allocator of macOS supports forks.
    unsafe {
        fork(&kept, || {
            let result = child(RightReceiver::connect().unwrap());
            writer.write_all(&[result]).unwrap();
            0
        })
    }
    .unwrap();
    (handover.end().unwrap(), reader)
}

/// Returns the byte that a child has sent.
fn result_of(mut reader: PipeReader) -> u8 {
    let mut result = [0];
    reader.read_exact(&mut result).unwrap();
    result[0]
}

#[test]
fn a_child_receives_rights_and_can_use_them() {
    let (mut sender, result) = fork_with(|receiver| {
        let rights = receiver.receive(LONG).unwrap();
        // A message to the port of the parent shows that the right works.
        send(rights[1].name(), Vec::new(), LONG).unwrap();
        u8::try_from(rights.len()).unwrap()
    });
    let [first, second] = [(); 2].map(|()| ReceiveRight::new().unwrap());
    let rights = [&first, &second].map(|port| port.sender().unwrap());
    sender.send(rights.into()).unwrap();
    assert!(receive(second.0, LONG).unwrap().is_empty());
    assert_eq!(result_of(result), 2);
    let nothing = receive(first.0, Duration::from_millis(1)).unwrap_err();
    assert_eq!(nothing.kind(), ErrorKind::TimedOut);
}

#[test]
fn a_child_can_have_a_child_with_a_channel() {
    let (_sender, result) = fork_with(|_| {
        // Without a channel of its own, the child of the child finds none.
        let (_sender, result) = fork_alone_with(|_| u8::from(registered().is_err()));
        result_of(result)
    });
    assert_eq!(result_of(result), 1);
}

#[test]
fn the_end_of_the_receiver_is_an_error() {
    let (mut sender, result) = fork_with(|_| 0);
    assert_eq!(result_of(result), 0);
    let port = ReceiveRight::new().unwrap();
    // The kernel destroys the port shortly after the end of the pipe.
    let failed = (0..1000).any(|_| {
        std::thread::sleep(Duration::from_millis(1));
        sender.send(vec![port.sender().unwrap()]).is_err()
    });
    assert!(failed);
}

#[test]
fn a_message_has_a_maximum_number_of_rights() {
    let port = ReceiveRight::new().unwrap();
    let rights = |count| (0..count).map(|_| port.sender().unwrap()).collect();
    let refused = send(port.0, rights(MAX_RIGHTS + 1), LONG).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::InvalidInput);
    send(port.0, rights(MAX_RIGHTS), LONG).unwrap();
    assert_eq!(receive(port.0, LONG).unwrap().len(), MAX_RIGHTS);
}

/// Returns the number of references to a right to send.
fn reference_count(name: mach_port_t) -> u32 {
    // SAFETY: this is the declaration in `mach/mach_port.h`.
    unsafe extern "C" {
        fn mach_port_get_refs(
            task: mach_port_t,
            name: mach_port_t,
            right: u32,
            count: *mut u32,
        ) -> kern_return_t;
    }
    let mut count = 0;
    // SAFETY: the kernel writes one number.
    let result = unsafe { mach_port_get_refs(this_task(), name, SEND, &raw mut count) };
    check("count the references", result).unwrap();
    count
}

#[test]
fn a_message_that_does_not_fit_returns_its_rights() {
    let [full, sent] = [(); 2].map(|()| ReceiveRight::new().unwrap());
    let destination = full.sender().unwrap();
    let kept = sent.sender().unwrap();
    let send_one = || {
        let rights = vec![sent.sender().unwrap()];
        send(destination.name(), rights, Duration::from_millis(1))
    };
    let error = (0..100).find_map(|_| send_one().err()).unwrap();
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    assert_eq!(reference_count(kept.name()), 1);
    assert_eq!(reference_count(destination.name()), 1);
}
