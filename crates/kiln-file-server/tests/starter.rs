//! Tests of the process that starts file servers for a confined VM process.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(unsafe_code, reason = "only the program can allow forks")]

use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::{env, process, thread};

use kiln_confinement::{Confinement, ThreadKind};
use kiln_file_server::{Access, Connection, ExtendedAttributes, ServerStarter};
use kiln_units::ByteSize;
use kiln_unix_socket::send_with_files;
use rustix::fs::{Mode, OFlags, open};

/// The message that requests a server for a directory to which the guest may write.
const WRITABLE: [u8; 3] = [1, 1, 0];

/// A shared directory, which is removed on drop.
struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        let path = env::temp_dir().join(format!("kiln-starter-{}-{name}", process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    /// Opens the directory for reading, with additional flags.
    fn open(&self, flags: OFlags) -> OwnedFd {
        // `File::options` would ignore `O_PATH`, because `O_ACCMODE` of musl contains it.
        open(&self.0, flags | OFlags::CLOEXEC, Mode::empty()).unwrap()
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs a function with a starter in a thread with the filter of a VM with hotplug.
fn in_confined_thread(test: impl FnOnce(&ServerStarter) + Send + 'static) {
    // SAFETY: the tests use the allocator of musl, which supports forks, and no logger.
    unsafe { kiln_fork::allow_forks_with_threads() };
    let starter = ServerStarter::start().unwrap();
    let thread = thread::spawn(move || {
        let confinement = Confinement::new(ThreadKind::HotplugControl).unwrap();
        confinement.apply().unwrap();
        test(&starter);
    });
    thread.join().unwrap();
}

/// Starts a server without extended attributes.
fn start(
    starter: &ServerStarter,
    directory: &OwnedFd,
    access: Access,
) -> std::io::Result<Connection> {
    starter.start_server(directory, access, ExtendedAttributes::Unsupported)
}

/// Checks that a server handles frames, and forks.
#[track_caller]
fn check(connection: &Connection) {
    connection.restore(None).unwrap();
    connection.save(ByteSize::ZERO).unwrap();
    let fork = connection.fork_server().unwrap();
    fork.save(ByteSize::ZERO).unwrap();
}

#[test]
fn a_confined_thread_starts_servers() {
    let shared = Directory::new("servers");
    let (readable, writable) = (shared.open(OFlags::empty()), shared.open(OFlags::APPEND));
    in_confined_thread(move |starter| {
        for _ in 0..3 {
            check(&start(starter, &readable, Access::ReadOnly).unwrap());
            check(&start(starter, &writable, Access::ReadWrite).unwrap());
        }
    });
}

#[test]
fn the_flags_of_the_directory_determine_the_access() {
    let shared = Directory::new("flags");
    let (readable, writable) = (shared.open(OFlags::empty()), shared.open(OFlags::APPEND));
    let unreadable = shared.open(OFlags::PATH);
    let file = OwnedFd::from(File::open("/dev/null").unwrap());
    in_confined_thread(move |starter| {
        for (file, access) in [
            (&readable, Access::ReadWrite),
            (&writable, Access::ReadOnly),
            (&unreadable, Access::ReadOnly),
            (&file, Access::ReadOnly),
        ] {
            let error = start(starter, file, access).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        }
    });
}

/// A thread that a guest has taken over can send messages that this crate would not.
#[test]
fn the_starter_checks_the_flags_too() {
    let shared = Directory::new("checks");
    let readable = shared.open(OFlags::empty());
    let writable = shared.open(OFlags::APPEND);
    let unreadable = shared.open(OFlags::PATH);
    in_confined_thread(move |starter| {
        for directory in [&readable, &unreadable] {
            let (mut near, far) = UnixStream::pair().unwrap();
            let files = [directory.as_fd(), far.as_fd()];
            send_with_files(starter, &WRITABLE, &files).unwrap();
            drop(far);
            // The starter closes the socket, and no server has it.
            assert_eq!(near.read(&mut [0]).unwrap(), 0);
        }
        check(&start(starter, &writable, Access::ReadWrite).unwrap());
    });
}

#[test]
fn a_child_uses_the_starter_after_an_invalid_message_of_its_parent() {
    let shared = Directory::new("child");
    let readable = shared.open(OFlags::empty());
    in_confined_thread(move |starter| {
        let child = starter.for_child().unwrap();
        // A message without files has no effect, and an unknown one ends the connection.
        send_with_files(starter, &WRITABLE, &[]).unwrap();
        check(&start(starter, &readable, Access::ReadOnly).unwrap());
        send_with_files(starter, &[7; 3], &[]).unwrap();
        check(&start(&child, &readable, Access::ReadOnly).unwrap());
        let refused = start(starter, &readable, Access::ReadOnly);
        refused.and_then(|server| server.restore(None)).unwrap_err();
    });
}
