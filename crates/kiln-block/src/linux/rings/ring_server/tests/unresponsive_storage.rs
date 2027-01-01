//! A file on storage that does not respond to its end.
//!
//! The storage is a FUSE file system that consists of a single file. The thread of the test that
//! serves it withholds the answer to `FUSE_FLUSH`, for which every `close` waits. Each test has its
//! own process, because the ring servers of other tests would inherit the file and wait too.

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::os::fd::BorrowedFd;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use std::{env, process};

use kiln_test_process::in_own_process;
use rustix::mount::{MountFlags, UnmountFlags, mount, unmount};

use super::*;

/// The time after which the storage responds in any case, so that a failed test ends.
const LONG_PAUSE: Duration = Duration::from_secs(10);

/// The requests that the file system answers with success. All others are not supported.
const OPEN: u32 = 14;
const FLUSH: u32 = 25;
const INIT: u32 = 26;

/// The requests without an answer.
const FORGET: u32 = 2;

/// The size of the header of a request.
const HEADER_SIZE: usize = 40;

/// The mounted file.
struct Storage {
    /// Its path.
    path: PathBuf,
    /// Lets the storage respond to the end of files.
    release: Sender<()>,
    /// Receives a message when the storage stops to respond.
    blocked: Receiver<()>,
    /// The thread of the file system, until its end. It returns whether it has waited in vain for
    /// the release.
    thread: Option<JoinHandle<bool>>,
}

impl Storage {
    /// Mounts the file under a path with this name.
    fn new(name: &str) -> Self {
        let path = env::temp_dir().join(format!("kiln-{name}-{}", process::id()));
        fs::write(&path, "").unwrap();
        let mut options = OpenOptions::new();
        let connection = options.read(true).write(true).open("/dev/fuse");
        let connection = connection.expect("the kernel module `fuse` is necessary");
        let descriptor = connection.as_raw_fd();
        let data = format!("fd={descriptor},rootmode=100644,user_id=0,group_id=0\0");
        let data = CStr::from_bytes_with_nul(data.as_bytes()).unwrap();
        mount("kiln-test", &path, "fuse", MountFlags::empty(), data).unwrap();
        let (release, released) = channel();
        let (is_blocked, blocked) = channel();
        let thread = thread::spawn(move || serve(&connection, &released, &is_blocked));
        Self {
            path,
            release,
            blocked,
            thread: Some(thread),
        }
    }

    /// Opens the file.
    fn open(&self) -> File {
        let mut options = OpenOptions::new();
        options.read(true).write(true).open(&self.path).unwrap()
    }

    /// Waits until the end of a file has blocked the storage. All other requests then wait too.
    fn wait_until_blocked(&self) {
        self.blocked.recv_timeout(LONG_PAUSE).unwrap();
    }

    /// Lets the storage respond, and removes it once the server has closed its files. `file` is the
    /// file of the test. The server must not have waited for the storage before.
    fn release_files_of(mut self, server: &mut Server, file: File) {
        self.release.send(()).unwrap();
        drop(file);
        let deadline = Instant::now() + LONG_PAUSE;
        while server.closing.usages().count() != 0 {
            assert!(Instant::now() < deadline, "the files stay open");
            thread::sleep(Duration::from_millis(1));
            server.closing.update();
        }
        let thread = self.thread.take().unwrap();
        drop(self);
        let was_in_vain = thread.join().unwrap();
        assert!(!was_in_vain, "the server has waited for the storage");
    }
}

/// Without this, a failed test would never end: its process would wait for the storage that it has
/// served itself.
impl Drop for Storage {
    fn drop(&mut self) {
        // With `FORCE`, the kernel ends all requests.
        let _ = unmount(&self.path, UnmountFlags::FORCE | UnmountFlags::DETACH);
        let _ = fs::remove_file(&self.path);
    }
}

/// Answers the requests of the kernel until the end of the file system. Reports the first request
/// that waits to `is_blocked`.
fn serve(mut connection: &File, released: &Receiver<()>, is_blocked: &Sender<()>) -> bool {
    let mut is_released = false;
    let mut was_in_vain = false;
    let mut request = vec![0; 1 << 17];
    // The kernel reports the end of the file system with an error.
    while let Ok(size) = connection.read(&mut request) {
        assert!(size >= HEADER_SIZE);
        let number = |position: usize| {
            let bytes = request[position..].first_chunk().unwrap();
            u32::from_ne_bytes(*bytes)
        };
        let (operation, unique) = (number(4), &request[8..16]);
        let (error, content) = match operation {
            FORGET => continue,
            INIT => {
                // The version of the protocol, and a limit for writes.
                let mut content = [0_u32; 16];
                (content[0], content[1], content[5]) = (7, 31, 4096);
                (0, content.as_bytes().to_vec())
            }
            // No handle and no flags.
            OPEN => (0, vec![0; 16]),
            FLUSH => {
                if !is_released {
                    let _ = is_blocked.send(());
                    was_in_vain |= released.recv_timeout(LONG_PAUSE).is_err();
                    is_released = true;
                }
                (0, Vec::new())
            }
            _ => (-libc::ENOSYS, Vec::new()),
        };
        let size = u32::try_from(16 + content.len()).unwrap();
        let header = [&size.to_ne_bytes()[..], &error.to_ne_bytes(), unique];
        let answer = [&header.concat()[..], &content].concat();
        // A request can be cancelled in the meantime.
        let _ = connection.write(&answer);
    }
    was_in_vain
}

#[test]
#[ignore = "needs root"]
fn unresponsive_storage_of_a_vm_does_not_block_others() {
    in_own_process(|| {
        let storage = Storage::new("unresponsive");
        let file = storage.open();
        let (mut server, client) = server();
        let (other, ended) = (connect(&client), connect(&client));
        // The next message of a VM replaces its request, and the end of a VM cancels it.
        for client in [&client, &ended] {
            let message = Message::Ring { token: 1, size: 8 }.to_bytes();
            for count in [1, 3] {
                send_with_files(client, &message, &vec![file.as_fd(); count]).unwrap();
            }
        }
        receive_all(&mut server);
        request(&client, 2, 8);
        drop(ended);
        receive_all(&mut server);
        assert!(is_served(&mut server, &other, 1));
        server.closing.update();
        // The files still count for the VMs that have sent them.
        assert_eq!(server.closing.usages().count(), 8);

        storage.release_files_of(&mut server, file);
    });
}

/// The server does not use these files, or not for their purpose.
#[test]
#[ignore = "needs root"]
fn unresponsive_storage_in_invalid_messages_does_not_block_others() {
    in_own_process(|| {
        let storage = Storage::new("unused");
        let file = storage.open();
        let (mut server, client) = server();
        let [other, invalid, short] = [(); 3].map(|()| connect(&client));
        receive_all(&mut server);
        let (socket, _end) = UnixStream::pair().unwrap();
        let name = SocketName::new(OsStr::new("socket")).unwrap();
        let message = |message: Message, files: &[BorrowedFd<'_>]| {
            send_with_files(&client, &message.to_bytes(), files).unwrap();
        };
        message(Message::Connection, &[file.as_fd()]);
        receive_all(&mut server);
        storage.wait_until_blocked();
        message(Message::Listener, &[file.as_fd()]);
        message(Message::Connection, &[socket.as_fd(), file.as_fd()]);
        message(Message::Socket(name), &[file.as_fd(), file.as_fd()]);
        // The server does not accept this message from a VM without such devices.
        message(Message::StreamSocket(name), &[file.as_fd(), file.as_fd()]);
        let bytes = [u8::MAX; MESSAGE_SIZE];
        send_with_files(&invalid, &bytes, &[file.as_fd()]).unwrap();
        send_with_files(&short, &bytes[1..], &[file.as_fd()]).unwrap();
        receive_all(&mut server);
        assert!(is_served(&mut server, &other, 1));
        server.closing.update();
        assert_eq!(server.closing.usages().count(), 9);
        storage.release_files_of(&mut server, file);
    });
}
