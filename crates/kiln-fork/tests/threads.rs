//! A test of the check for other threads. The setting applies to the whole process, so this must be
//! the only test in this file.
#![cfg(target_os = "linux")]
#![expect(unsafe_code, reason = "`fork` is unsafe")]

use std::sync::mpsc::channel;
use std::thread;

use kiln_fork::{allow_forks_with_threads, check_threads, fork};
use rustix::process::{WaitOptions, WaitStatus, waitpid};

#[test]
fn a_process_with_several_threads_needs_a_permission() {
    let (end, waiting) = channel::<()>();
    let other = thread::spawn(move || waiting.recv());
    let error = check_threads().unwrap_err();
    assert!(error.to_string().contains("several threads"), "{error}");

    // SAFETY: the child uses no files, and the allocator of the tests supports forks.
    let child = unsafe { fork(&[], || check_threads().is_err().into()) }.unwrap();
    let (_, status) = waitpid(Some(child), WaitOptions::empty()).unwrap().unwrap();
    assert_eq!(WaitStatus::exit_status(status), Some(0));

    // SAFETY: the allocator of the tests supports forks, and there is no logger.
    unsafe { allow_forks_with_threads() };
    check_threads().unwrap();
    drop(end);
    other.join().unwrap().unwrap_err();
}
