//! A test of a ring server with more children than the initial limit of open files allows. The
//! limit applies to the whole process, so this must be the only test in this file.
#![cfg(target_os = "linux")]
#![expect(unsafe_code, reason = "only the program can allow forks")]

use std::io::Read;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;

use kiln_block::{RingSupply, SocketTypes};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

#[test]
fn a_vm_can_have_more_children_than_the_default_limit_of_open_files() {
    // SAFETY: the allocator of the tests supports forks, and there is no logger.
    unsafe { kiln_fork::allow_forks_with_threads() };
    let limit = getrlimit(Resource::Nofile);
    let low = Rlimit {
        current: Some(64),
        ..limit
    };
    setrlimit(Resource::Nofile, low).unwrap();
    let (parent, _) = RingSupply::with_server(SocketTypes::Messages).unwrap();
    setrlimit(Resource::Nofile, limit).unwrap();

    let children: Vec<_> = (0..200).map(|_| parent.for_child().unwrap()).collect();
    // The server notices the end of the last child after it has received all connections.
    let last = children.last().unwrap().socket().unwrap();
    let mut last = UnixStream::from(last.try_clone_to_owned().unwrap());
    last.shutdown(Shutdown::Write).unwrap();
    assert_eq!(last.read(&mut [0]).unwrap(), 0);
    // An error would have ended the connection of the parent.
    let socket = parent.socket().unwrap();
    let mut files = [PollFd::from_borrowed_fd(socket, PollFlags::IN)];
    assert_eq!(poll(&mut files, Some(&Timespec::default())).unwrap(), 0);
}
