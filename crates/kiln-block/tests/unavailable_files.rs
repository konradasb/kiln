//! A test of a ring server that cannot open the files of a message. The limit applies to the whole
//! process, so this must be the only test in this file.
#![cfg(target_os = "linux")]
#![expect(unsafe_code, reason = "only the program can allow forks")]

use std::fs::File;
use std::io::Read;
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::{Duration, Instant};

use kiln_block::{RingSupply, SocketTypes};
use kiln_unix_socket::send_with_files;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::process::{Resource, Rlimit, setrlimit};

/// The size of a message to the server, which would end the connection after a shorter one.
const MESSAGE_SIZE: usize = 109;

#[test]
fn a_vm_keeps_its_connection_after_a_message_with_too_many_files() {
    // SAFETY: the allocator of the tests supports forks, and there is no logger.
    unsafe { kiln_fork::allow_forks_with_threads() };
    // The server cannot raise its limit beyond this one.
    let limit = Rlimit {
        current: Some(128),
        maximum: Some(128),
    };
    setrlimit(Resource::Nofile, limit).unwrap();
    let (parent, _) = RingSupply::with_server(SocketTypes::Messages).unwrap();
    let socket = parent.socket().unwrap();
    let file = File::open("/dev/null").unwrap();
    let mut request = [0; MESSAGE_SIZE];
    request[0] = 1;
    let size = send_with_files(socket, &request, &[file.as_fd(); 200]).unwrap();
    assert_eq!(size, MESSAGE_SIZE);

    // The server receives this connection after the message, and then notices its end. Until it has
    // received the message, the kernel refuses further files of a user without privileges.
    let started = Instant::now();
    let child = loop {
        match parent.for_child() {
            Err(error)
                if error.raw_os_error() == Some(Errno::TOOMANYREFS.raw_os_error())
                    && started.elapsed() < Duration::from_secs(10) =>
            {
                thread::sleep(Duration::from_millis(1));
            }
            child => break child.unwrap(),
        }
    };
    let mut child = UnixStream::from(child.socket().unwrap().try_clone_to_owned().unwrap());
    child.shutdown(Shutdown::Write).unwrap();
    assert_eq!(child.read(&mut [0]).unwrap(), 0);
    let mut files = [PollFd::from_borrowed_fd(socket, PollFlags::IN)];
    assert_eq!(poll(&mut files, Some(&Timespec::default())).unwrap(), 0);
}
