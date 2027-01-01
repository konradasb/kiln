//! Tests of a starter with a low limit of open files. The limit applies to the whole process, so
//! all tests in this file must use the same one.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(unsafe_code, reason = "only the program can allow forks")]

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use kiln_file_server::{Access, Connection, ExtendedAttributes, ServerForks, ServerStarter};
use kiln_unix_socket::send_with_files;
use rustix::process::{Resource, Rlimit, setrlimit};

/// The limit of open files. The starter cannot raise it.
const LIMIT: u64 = 128;

/// The message that requests a server for a directory that the guest may only read.
const READ_ONLY: [u8; 3] = [1, 0, 0];

/// The time limit for the exit of servers.
const DEADLINE: Duration = Duration::from_secs(30);

/// Lets only one test run at a time. The kernel limits the files in unread messages of a user
/// without privileges, and one of the tests sends more than the limit.
static TURN: Mutex<()> = Mutex::new(());

/// Starts a starter with [`LIMIT`].
fn starter() -> ServerStarter {
    // SAFETY: the tests use the allocator of musl, which supports forks, and no logger.
    unsafe { kiln_fork::allow_forks_with_threads() };
    let limit = Rlimit {
        current: Some(LIMIT),
        maximum: Some(LIMIT),
    };
    setrlimit(Resource::Nofile, limit).unwrap();
    ServerStarter::start(ServerForks::Refused, None).unwrap()
}

/// Starts a server for a directory, and waits until it is ready.
fn start(starter: &ServerStarter, directory: &OwnedFd) -> io::Result<Connection> {
    let attributes = ExtendedAttributes::Unsupported;
    let server = starter.start_server(directory, Access::ReadOnly, attributes)?;
    server.restore(None)?;
    Ok(server)
}

#[test]
fn a_child_cannot_use_up_the_servers_of_its_parent() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let parent = starter();
    let directory = OwnedFd::from(File::open("/").unwrap());
    let child = parent.for_child().unwrap();
    let servers = (0..LIMIT).map_while(|_| start(&child, &directory).ok());
    let mut servers: Vec<_> = servers.collect();
    // 64 files are for the VMs. The parent has one of them, and the child another.
    assert_eq!(servers.len(), 31);
    let _of_parent = start(&parent, &directory).unwrap();
    start(&child, &directory).unwrap_err();

    // The starter notices the exit of servers.
    servers.truncate(20);
    let deadline = Instant::now() + DEADLINE;
    while start(&child, &directory).is_err() {
        assert!(Instant::now() < deadline, "the servers still count");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_vm_keeps_its_connection_after_a_message_with_too_many_files() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let starter = starter();
    let directory = OwnedFd::from(File::open("/").unwrap());
    let (mut near, far) = UnixStream::pair().unwrap();
    let mut files = [directory.as_fd(); 200];
    files[1] = far.as_fd();
    send_with_files(&starter, &READ_ONLY, &files).unwrap();
    // The starter confirms each message on macOS. An unread confirmation would count for the next
    // message.
    #[cfg(target_os = "macos")]
    assert_eq!(rustix::io::read(&starter, &mut [0; 1]).unwrap(), 1);
    drop(far);
    // The starter closes the socket without a server.
    assert_eq!(near.read(&mut [0]).unwrap(), 0);
    start(&starter, &directory).unwrap();
}
