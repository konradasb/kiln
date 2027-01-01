use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::thread;
use std::thread::JoinHandle;
use std::time::Duration;

use kiln_confinement::ThreadKind;
use kiln_disk_protocol::DiskServer;
use kiln_test_files::TestDirectory;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::OFlags;
use vmm_sys_util::signal::{Killable, SIGRTMIN};

use super::super::entry::Entry;
use super::*;
use crate::disk_file::DiskFile;
use socket_connection::SocketName;

/// The number of entries of the rings.
const SIZE: u16 = 8;

/// Returns a supply with a ring server. The tests run in parallel threads.
fn supply_with_server() -> RingSupply {
    supply_with_types(SocketTypes::Messages)
}

/// Returns a supply with a ring server that connects to sockets of these types.
fn supply_with_types(types: SocketTypes) -> RingSupply {
    // SAFETY: the tests use the allocator of musl, which supports forks, and no logger.
    unsafe { kiln_fork::allow_forks_with_threads() };
    RingSupply::with_server(types).unwrap().0
}

/// Runs a function in a confined thread with this supply and an open file.
fn in_confined_thread(
    supply: RingSupply,
    kind: ThreadKind,
    test: impl FnOnce(&RingSupply, &File) + Send + 'static,
) {
    confined_thread(supply, kind, test).join().unwrap();
}

/// Starts a confined thread that runs a function with this supply and an open file.
fn confined_thread(
    supply: RingSupply,
    kind: ThreadKind,
    test: impl FnOnce(&RingSupply, &File) + Send + 'static,
) -> JoinHandle<()> {
    let file = File::open("/dev/null").unwrap();
    thread::spawn(move || {
        supply.confine(&Confinement::new(kind).unwrap()).unwrap();
        test(&supply, &file);
    })
}

/// Reads from the file of a ring.
fn read(queues: &mut KernelQueues) {
    let entry = Entry::read(DiskFile::Base, &[], 0);
    // SAFETY: the entry contains no addresses.
    assert!(unsafe { queues.push(&entry) });
    queues.submit().unwrap();
    let completion = loop {
        match queues.next_completion() {
            Some(completion) => break completion,
            None => thread::yield_now(),
        }
    };
    assert_eq!(completion.result, 0);
}

#[test]
fn a_supply_without_a_server_ends_with_the_confinement() {
    let supply = RingSupply::until_confinement();
    let file = File::open("/dev/null").unwrap();
    read(&mut supply.create(&[file.as_fd()], SIZE).unwrap());
    in_confined_thread(supply, ThreadKind::Control, |supply, file| {
        assert!(!supply.has_rings());
        let error = supply.create(&[file.as_fd()], SIZE).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    });
}

#[test]
fn a_confined_thread_receives_rings_from_the_server() {
    let supply = supply_with_server();
    in_confined_thread(supply, ThreadKind::HotplugControl, |supply, file| {
        for _ in 0..3 {
            let mut rings: Vec<_> = (0..4)
                .map(|_| supply.create(&[file.as_fd()], SIZE).unwrap())
                .collect();
            rings.iter_mut().for_each(read);
        }
    });
}

/// The kernel restarts an interrupted system call, and the server would receive the call again. The
/// kernel also interrupts the threads that have used a ring after the end of this ring.
#[test]
#[expect(
    clippy::as_conversions,
    reason = "the C library takes the function pointer as an integer"
)]
fn a_signal_does_not_affect_the_creation_of_a_ring() {
    extern "C" fn ignore(_: libc::c_int) {}
    let signal = SIGRTMIN();
    // SAFETY: a zeroed `sigaction` is valid, and the handler does nothing.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = ignore as extern "C" fn(libc::c_int) as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART;
        let result = libc::sigaction(signal, &raw const action, std::ptr::null_mut());
        assert_eq!(result, 0);
    }
    let supply = supply_with_server();
    let thread = confined_thread(supply, ThreadKind::HotplugControl, |supply, file| {
        for _ in 0..500 {
            supply.create(&[file.as_fd()], SIZE).unwrap();
        }
    });
    while !thread.is_finished() {
        thread.kill(signal).unwrap();
        thread::sleep(Duration::from_micros(20));
    }
    thread.join().unwrap();
}

#[test]
fn the_server_survives_invalid_messages() {
    let supply = supply_with_server();
    in_confined_thread(supply, ThreadKind::HotplugControl, |supply, file| {
        let server = supply.server.as_ref().unwrap();
        let file = file.as_fd();
        let ring = Message::Ring { token: 1, size: 1 };
        // No file, a second listener, and a file that is no socket.
        send(server, ring, &[]).unwrap();
        send(server, Message::Listener, &[file]).unwrap();
        for _ in 0..100 {
            send(server, ring, &[file]).unwrap();
        }
        // A call without a message.
        // SAFETY: the kernel does not execute the call.
        let result = unsafe {
            libc::syscall(
                libc::SYS_io_uring_setup,
                8_u64,
                std::ptr::null::<RingDescription>(),
            )
        };
        assert_eq!(result, -1);
        assert_eq!(io::Error::last_os_error().kind(), ErrorKind::InvalidInput);
        // More entries than the kernel permits.
        assert!(supply.create(&[file], u16::MAX).is_err());
        read(&mut supply.create(&[file], SIZE).unwrap());
    });
}

#[test]
fn a_child_uses_the_server_after_an_invalid_message_of_its_parent() {
    let supply = supply_with_server();
    in_confined_thread(supply, ThreadKind::ForkingControl, |supply, file| {
        let child = supply.for_child().unwrap();
        let server = supply.server.as_ref().unwrap();
        send_with_files(server, &[7; 1000], &[file.as_fd()]).unwrap();
        for _ in 0..3 {
            read(&mut child.create(&[file.as_fd()], SIZE).unwrap());
        }
        assert!(supply.create(&[file.as_fd()], SIZE).is_err());
    });
}

/// The server then has both ends of the connection, so it cannot notice that the other one is
/// closed.
#[test]
fn a_server_with_both_ends_of_a_connection_ends_after_the_vm() {
    // The server also connects to other programs on a host that forbids `io_uring`.
    for source in [Source::ThisThread, Source::Nowhere] {
        // SAFETY: the tests use the allocator of musl, which supports forks, and no logger.
        unsafe { kiln_fork::allow_forks_with_threads() };
        let (supply, end) = RingSupply::with_server(SocketTypes::Messages).unwrap();
        *supply.lock() = source;
        let end = end.unwrap();
        let has_ended = |timeout: Duration| {
            let timeout = timeout.try_into().unwrap();
            poll(&mut [PollFd::new(&end, PollFlags::IN)], Some(&timeout)).unwrap() == 1
        };
        assert!(!has_ended(Duration::ZERO));
        in_confined_thread(supply, ThreadKind::HotplugControl, |supply, _| {
            let server = supply.server.as_ref().unwrap();
            send(server, Message::Connection, &[server.as_fd()]).unwrap();
        });
        assert!(has_ended(Duration::from_secs(10)), "{source:?}");
    }
}

/// A directory with a disk server, which is removed on drop.
struct ServerDirectory(TestDirectory);

impl ServerDirectory {
    fn new(name: &str) -> (Self, DiskServer) {
        let directory = TestDirectory::new(name);
        let server = DiskServer::listen(&directory.join("socket")).unwrap();
        (Self(directory), server)
    }

    /// Opens the directory only for path resolution, as a client does.
    fn open(&self) -> File {
        let mut options = File::options();
        let flags = OFlags::PATH | OFlags::DIRECTORY;
        let options = options.read(true).custom_flags(flags.bits().cast_signed());
        options.open(&self.0).unwrap()
    }
}

#[test]
fn a_confined_thread_connects_through_the_server() {
    let (directory, server) = ServerDirectory::new("connects");
    let opened = directory.open();
    let outside = directory.0.join("socket");
    let supply = supply_with_server();
    // A connection exists before the disk server accepts it, so a silent one delays nothing.
    in_confined_thread(supply, ThreadKind::HotplugControl, move |supply, file| {
        let connect = |name: &OsStr| supply.connect(opened.as_fd(), name);
        for _ in 0..3 {
            connect("socket".as_ref()).unwrap();
        }
        let error = connect("missing".as_ref()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
        let error = connect(outside.as_os_str()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        let error = supply.connect(file.as_fd(), "socket".as_ref()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotADirectory);
        // The server still creates rings.
        read(&mut supply.create(&[file.as_fd()], SIZE).unwrap());
    });
    for _ in 0..3 {
        server.accept().unwrap();
    }
}

#[test]
fn only_a_server_for_back_ends_connects_to_streams() {
    let directory = ServerDirectory(TestDirectory::new("streams"));
    let listener = UnixListener::bind(directory.0.join("socket")).unwrap();
    for (types, is_permitted) in [
        (SocketTypes::Messages, false),
        (SocketTypes::MessagesAndStreams, true),
    ] {
        let opened = directory.open();
        let supply = supply_with_types(types);
        in_confined_thread(supply, ThreadKind::HotplugControl, move |supply, _| {
            let name = OsStr::new("socket");
            let connection = supply.connect_to_stream(opened.as_fd(), name);
            assert_eq!(connection.is_ok(), is_permitted, "{connection:?}");
            // The type of the socket is wrong.
            supply.connect(opened.as_fd(), name).unwrap_err();
            let missing = supply.connect_to_stream(opened.as_fd(), "missing".as_ref());
            missing.unwrap_err();
        });
    }
    listener.set_nonblocking(true).unwrap();
    listener.accept().unwrap();
    let error = listener.accept().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::WouldBlock);
}

/// A guest can create a link in the directory if it is also shared with the guest.
#[test]
fn the_server_does_not_follow_a_link_to_another_socket() {
    let directory = ServerDirectory(TestDirectory::new("link"));
    let (other, disks) = ServerDirectory::new("link-target");
    let streams = UnixListener::bind(other.0.join("streams")).unwrap();
    for name in ["socket", "streams"] {
        symlink(other.0.join(name), directory.0.join(name)).unwrap();
    }
    let opened = directory.open();
    let supply = supply_with_types(SocketTypes::MessagesAndStreams);
    in_confined_thread(supply, ThreadKind::HotplugControl, move |supply, _| {
        let results = [
            supply.connect(opened.as_fd(), "socket".as_ref()),
            supply.connect_to_stream(opened.as_fd(), "streams".as_ref()),
        ];
        for result in results {
            let error = result.unwrap_err();
            assert_eq!(error.raw_os_error(), Some(libc::ELOOP), "{error}");
        }
    });
    streams.set_nonblocking(true).unwrap();
    let error = streams.accept().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::WouldBlock);
    drop(disks);
}

#[test]
fn the_server_does_not_connect_for_a_thread_that_has_given_up() {
    let directory = ServerDirectory(TestDirectory::new("given-up"));
    let listener = UnixListener::bind(directory.0.join("socket")).unwrap();
    let opened = directory.open();
    let supply = supply_with_types(SocketTypes::MessagesAndStreams);
    let name = OsStr::new("socket");
    let (answer, sender) = UnixStream::pair().unwrap();
    drop(answer);
    let message = Message::StreamSocket(SocketName::new(name).unwrap());
    let files = [sender.as_fd(), opened.as_fd()];
    send(supply.server.as_ref().unwrap(), message, &files).unwrap();
    // The server handles the messages in order.
    let _connection = supply.connect_to_stream(opened.as_fd(), name).unwrap();
    listener.set_nonblocking(true).unwrap();
    listener.accept().unwrap();
    let error = listener.accept().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::WouldBlock);
}

#[test]
fn a_child_connects_through_the_server_of_its_parent() {
    let (directory, server) = ServerDirectory::new("child");
    let opened = directory.open();
    let supply = supply_with_server();
    in_confined_thread(supply, ThreadKind::ForkingControl, move |supply, _| {
        let child = supply.for_child().unwrap();
        child.connect(opened.as_fd(), "socket".as_ref()).unwrap();
    });
    server.accept().unwrap();
}

/// A thread that a guest has taken over can send a message that this program would not.
#[test]
fn the_server_refuses_a_path_instead_of_a_name() {
    let (directory, _server) = ServerDirectory::new("path");
    let opened = directory.open();
    let path = directory.0.join("socket");
    let supply = supply_with_server();
    let (answer, sender) = UnixStream::pair().unwrap();
    let mut bytes = Message::Connection.to_bytes();
    let path = path.as_os_str().as_bytes();
    bytes[0] = 3;
    bytes[1..=path.len()].copy_from_slice(path);
    let files = [sender.as_fd(), opened.as_fd()];
    send_with_files(supply.server.as_ref().unwrap(), &bytes, &files).unwrap();
    drop(sender);
    let mut result = [0; 4];
    (&answer).read_exact(&mut result).unwrap();
    assert_ne!(i32::from_ne_bytes(result), 0);
}
