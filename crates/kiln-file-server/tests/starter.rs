//! Tests of the process that starts file servers for a confined VM process.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(unsafe_code, reason = "only the program can allow forks")]

use std::fs::File;
use std::io::{ErrorKind, Read, pipe};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use kiln_confinement::{Confinement, ThreadKind};
use kiln_file_server::{Access, Connection, ExtendedAttributes, ServerForks, ServerStarter};
use kiln_test_files::TestDirectory;
use kiln_units::ByteSize;
use kiln_unix_socket::send_with_files;
use rustix::fs::{Mode, OFlags, open};

/// The message that passes the connection of a new VM.
const CONNECTION: [u8; 3] = [0; 3];

/// The message that requests a server for a directory to which the guest may write.
const WRITABLE: [u8; 3] = [1, 1, 0];

/// A shared directory, which is removed on drop.
struct Directory(TestDirectory);

impl Directory {
    fn new(name: &str) -> Self {
        Self(TestDirectory::new(name))
    }

    /// Opens the directory for reading, with additional flags.
    fn open(&self, flags: OFlags) -> OwnedFd {
        // `File::options` would ignore `O_PATH`, because `O_ACCMODE` of musl contains it.
        open(&*self.0, flags | OFlags::CLOEXEC, Mode::empty()).unwrap()
    }
}

/// The flag for a reference without access to the content, which macOS does not have.
#[cfg(target_os = "linux")]
const REFERENCE: Option<OFlags> = Some(OFlags::PATH);
#[cfg(target_os = "macos")]
const REFERENCE: Option<OFlags> = None;

/// Runs a test with a starter and open files, in a thread with the filter of a VM with hotplug.
#[cfg(target_os = "linux")]
fn when_confined<T: Send + 'static>(
    forks: ServerForks,
    open: impl FnOnce() -> T,
    test: impl FnOnce(&ServerStarter, T) + Send + 'static,
) {
    // SAFETY: the tests use the allocator of musl, which supports forks, and no logger.
    unsafe { kiln_fork::allow_forks_with_threads() };
    let starter = ServerStarter::start(forks, None).unwrap();
    let files = open();
    let thread = std::thread::spawn(move || {
        let confinement = Confinement::new(ThreadKind::HotplugControl).unwrap();
        confinement.apply().unwrap();
        test(&starter, files);
    });
    thread.join().unwrap();
}

/// Runs a test with a starter and open files, in a process with the profile of a VM with hotplug.
/// The profile applies to the whole process, so this is a fork of the test program.
#[cfg(target_os = "macos")]
fn when_confined<T>(
    forks: ServerForks,
    open: impl FnOnce() -> T,
    test: impl FnOnce(&ServerStarter, T),
) {
    use rustix::process::{WaitOptions, WaitStatus, waitpid};

    // SAFETY: the allocator of macOS supports forks, there is no logger, and the child uses no
    // value of another thread.
    unsafe { kiln_fork::allow_forks_with_threads() };
    let main = || {
        let starter = ServerStarter::start(forks, None).unwrap();
        let files = open();
        let confinement = Confinement::new(ThreadKind::HotplugControl).unwrap();
        confinement.apply().unwrap();
        test(&starter, files);
        0
    };
    // SAFETY: as above. The child opens all files itself.
    let child = unsafe { kiln_fork::fork(&[], main) }.unwrap();
    let ended = waitpid(Some(child), WaitOptions::empty()).unwrap();
    let (_, status) = ended.unwrap();
    assert_eq!(WaitStatus::exit_status(status), Some(0));
}

/// Starts a server without extended attributes.
fn start(
    starter: &ServerStarter,
    directory: &OwnedFd,
    access: Access,
) -> std::io::Result<Connection> {
    starter.start_server(directory, access, ExtendedAttributes::Unsupported)
}

/// Checks that a server handles frames, and that it can fork itself for the child of a VM.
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
    let open = || (shared.open(OFlags::empty()), shared.open(OFlags::APPEND));
    when_confined(
        ServerForks::Allowed,
        open,
        |starter, (readable, writable)| {
            for _ in 0..3 {
                check(&start(starter, &readable, Access::ReadOnly).unwrap());
                check(&start(starter, &writable, Access::ReadWrite).unwrap());
            }
        },
    );
}

/// A confined thread could otherwise create processes through a server, which its own filter
/// prevents.
#[test]
fn a_server_of_a_vm_without_forks_refuses_to_fork() {
    let shared = Directory::new("without-forks");
    let open = || {
        let directory = shared.open(OFlags::empty());
        let attributes = ExtendedAttributes::Unsupported;
        let forks = ServerForks::Refused;
        let first = Connection::start_server(&directory, Access::ReadOnly, attributes, forks, None);
        (first.unwrap(), directory)
    };
    when_confined(ServerForks::Refused, open, |starter, (first, directory)| {
        let added = start(starter, &directory, Access::ReadOnly).unwrap();
        for server in [first, added] {
            server.restore(None).unwrap();
            let error = server.fork_server().unwrap_err();
            assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{error}");
            // The server still handles requests.
            server.save(ByteSize::ZERO).unwrap();
        }
    });
}

#[test]
fn the_flags_of_the_directory_determine_the_access() {
    let shared = Directory::new("flags");
    let open = || {
        let mut files = vec![
            (shared.open(OFlags::empty()), Access::ReadWrite),
            (shared.open(OFlags::APPEND), Access::ReadOnly),
            (File::open("/dev/null").unwrap().into(), Access::ReadOnly),
        ];
        files.extend(REFERENCE.map(|flags| (shared.open(flags), Access::ReadOnly)));
        files
    };
    when_confined(ServerForks::Allowed, open, |starter, files| {
        for (file, access) in files {
            let error = start(starter, &file, access).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        }
    });
}

/// A thread that a guest has taken over can send messages that this crate would not.
#[test]
fn the_starter_checks_the_flags_too() {
    let shared = Directory::new("checks");
    let open = || {
        let refused = [Some(OFlags::empty()), REFERENCE].into_iter().flatten();
        let refused: Vec<_> = refused.map(|flags| shared.open(flags)).collect();
        (refused, shared.open(OFlags::APPEND))
    };
    when_confined(
        ServerForks::Allowed,
        open,
        |starter, (refused, writable)| {
            for directory in refused {
                let (mut near, far) = UnixStream::pair().unwrap();
                let files = [directory.as_fd(), far.as_fd()];
                send_with_files(starter, &WRITABLE, &files).unwrap();
                // A sender must wait for the starter to acknowledge the message before it closes
                // the passed socket, or macOS can lose the socket. This also keeps the
                // acknowledgements in step with the requests, as every method of a `ServerStarter`
                // does.
                wait_for_acknowledgement(starter);
                drop(far);
                // The starter closes the socket, and no server has it.
                assert_eq!(near.read(&mut [0]).unwrap(), 0);
            }
            check(&start(starter, &writable, Access::ReadWrite).unwrap());
        },
    );
}

/// Waits for the starter to acknowledge a message, as a `ServerStarter` does before it closes a
/// passed socket. The starter sends one byte for each message on macOS, and nothing on Linux.
fn wait_for_acknowledgement(starter: &ServerStarter) {
    #[cfg(target_os = "macos")]
    assert_eq!(rustix::io::read(starter.as_fd(), &mut [0; 1]).unwrap(), 1);
    #[cfg(not(target_os = "macos"))]
    let _ = starter;
}

#[test]
fn a_child_uses_the_starter_after_an_invalid_message_of_its_parent() {
    let shared = Directory::new("child");
    let open = || shared.open(OFlags::empty());
    when_confined(ServerForks::Allowed, open, |starter, readable| {
        let child = starter.for_child().unwrap();
        // A message without files has no effect, and an unknown one ends the connection.
        send_with_files(starter, &WRITABLE, &[]).unwrap();
        wait_for_acknowledgement(starter);
        check(&start(starter, &readable, Access::ReadOnly).unwrap());
        send_with_files(starter, &[7; 3], &[]).unwrap();
        check(&start(&child, &readable, Access::ReadOnly).unwrap());
        let refused = start(starter, &readable, Access::ReadOnly);
        refused.and_then(|server| server.restore(None)).unwrap_err();
    });
}

/// The starter then has both ends of its connection, so it cannot notice that the VM has closed it.
#[test]
fn a_starter_with_both_ends_of_a_connection_exits_after_the_vm() {
    // SAFETY: the tests use an allocator that supports forks, and no logger.
    unsafe { kiln_fork::allow_forks_with_threads() };
    let (end_of_vms, vms) = pipe().unwrap();
    let starter = ServerStarter::start(ServerForks::Allowed, Some(end_of_vms.into())).unwrap();
    send_with_files(&starter, &CONNECTION, &[starter.as_fd()]).unwrap();
    let connection = watch(&starter);
    drop(vms);
    // On macOS, a confirmation can precede the end.
    wait_for_exit(&connection);
}

/// Returns another descriptor of a connection, with a time limit for [`wait_for_exit`]. macOS
/// refuses the limit after the exit.
fn watch(connection: &impl AsFd) -> UnixStream {
    let socket = UnixStream::from(connection.as_fd().try_clone_to_owned().unwrap());
    socket.set_nonblocking(false).unwrap();
    let timeout = Duration::from_secs(10);
    socket.set_read_timeout(Some(timeout)).unwrap();
    socket
}

/// Waits until the process at the other end of a connection has exited, which closes that end.
#[track_caller]
fn wait_for_exit(mut connection: &UnixStream) {
    match connection.read_to_end(&mut Vec::new()) {
        // Linux reports this if the process has exited before it received a message.
        Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
        end => assert!(end.is_ok(), "{end:?}"),
    }
}

/// A message to a server can contain the other end of its connection. The server then cannot notice
/// that the VM has closed it. This test keeps the connections open instead.
#[test]
fn servers_with_an_open_connection_exit_after_the_vm() {
    // SAFETY: the tests use an allocator that supports forks, and no logger.
    unsafe { kiln_fork::allow_forks_with_threads() };
    let shared = Directory::new("end");
    let directory = shared.open(OFlags::empty());
    let (end_of_vms, vms) = pipe().unwrap();
    let (access, attributes) = (Access::ReadOnly, ExtendedAttributes::Unsupported);
    let (forks, end) = (ServerForks::Allowed, Some(end_of_vms.as_fd()));
    let first = Connection::start_server(&directory, access, attributes, forks, end).unwrap();
    let end_for_starter = end_of_vms.try_clone().unwrap();
    let starter = ServerStarter::start(forks, Some(end_for_starter.into())).unwrap();
    let added = start(&starter, &directory, access).unwrap();
    for server in [&first, &added] {
        server.restore(None).unwrap();
    }
    let of_children = [&first, &added].map(|server| server.fork_server().unwrap());
    // An incomplete frame, which the server waits for.
    send_with_files(&first, &[0; 3], &[first.as_fd()]).unwrap();
    let servers = [&first, &added].into_iter().chain(&of_children);
    let connections: Vec<_> = servers.map(watch).collect();
    drop(vms);
    connections.iter().for_each(wait_for_exit);
}
