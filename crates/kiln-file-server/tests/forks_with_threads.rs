//! A test of the start of a server in a process with several threads. The permission applies to the
//! whole process, so this must be the only test in this file.
#![expect(unsafe_code, reason = "only the program can allow forks")]

use std::fs::File;
use std::os::fd::OwnedFd;
use std::sync::mpsc::channel;
use std::{env, thread};

use kiln_file_server::{Access, Connection, ExtendedAttributes, ServerForks};

#[test]
fn a_file_server_does_not_start_beside_other_threads_without_a_permission() {
    let (end, waiting) = channel::<()>();
    let other = thread::spawn(move || waiting.recv());
    let directory = OwnedFd::from(File::open(env::temp_dir()).unwrap());
    let start = || {
        Connection::start_server(
            &directory,
            Access::ReadOnly,
            ExtendedAttributes::Unsupported,
            ServerForks::Refused,
            None,
        )
    };
    let error = start().unwrap_err();
    assert!(error.to_string().contains("several threads"), "{error}");
    // SAFETY: the allocator of the tests supports forks, and there is no logger.
    unsafe { kiln_fork::allow_forks_with_threads() };
    start().unwrap().restore(None).unwrap();
    drop(end);
    other.join().unwrap().unwrap_err();
}
