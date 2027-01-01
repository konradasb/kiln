//! Tests of transfers that the device executes itself.

use std::fs::File;
use std::io::{Seek, SeekFrom, pipe};
use std::os::fd::{AsFd, OwnedFd};
use std::time::Duration;

use kiln_event_loop::Step;
use kiln_test_files::TestDirectory;
use kiln_unix_socket::send_with_files;
use rustix::io::Errno;
use rustix::net::{RecvFlags, recv};

use super::*;

/// The kinds of a frame for a request without and with a file.
const KINDS: [u32; 2] = [0, 4];

/// The numbers of the grants for reads, and for reads and writes.
const READS: u32 = 1;
const READS_AND_WRITES: u32 = 2;

/// The numbers of `FUSE_READ`, `FUSE_WRITE`, `FUSE_RELEASE` and `FUSE_INIT`.
const READ: u32 = 15;
const WRITE: u32 = 16;
const RELEASE: u32 = 18;
const INITIALIZE: u32 = 26;

/// The number of the first open file.
const HANDLE: u64 = 3;

/// The size of the headers of a transfer.
const HEADERS: u64 = 80;

/// Returns a file with this content, which has no name any more.
fn file(content: &[u8]) -> File {
    let directory = TestDirectory::new("shared");
    let mut options = File::options();
    let options = options.read(true).write(true).create_new(true);
    let mut file = options.open(directory.join("file")).unwrap();
    file.write_all(content).unwrap();
    file
}

/// Returns the content of a file.
fn content_of(mut file: &File) -> Vec<u8> {
    let mut content = Vec::new();
    file.seek(SeekFrom::Start(0)).unwrap();
    file.read_to_end(&mut content).unwrap();
    content
}

/// A guest with an open file, and its file server.
struct Sharing {
    guest: DeviceUnderTest<SharedDirectory>,
    server: UnixStream,
    /// The number of the open file for the next requests.
    handle: u64,
}

impl Sharing {
    /// Returns a guest without open files.
    fn new() -> Self {
        Self::with_device(shared_directory())
    }

    /// Returns a guest without open files, with this device and this file server.
    fn with_device((guest, server): (DeviceUnderTest<SharedDirectory>, UnixStream)) -> Self {
        // A request that the device handles itself does not arrive.
        server
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        Self {
            guest,
            server,
            handle: HANDLE,
        }
    }

    /// Returns a guest whose device has received this file with this grant.
    fn with_file(file: impl Into<OwnedFd>, grant: u32) -> Self {
        let mut sharing = Self::new();
        sharing.send(READ, 0, 4096, &[]);
        sharing.pass(&file.into(), grant);
        sharing
    }

    /// Sends a request for a transfer. The size in its arguments can differ from that of the
    /// content.
    fn send(&mut self, operation: u32, offset: u64, size: u32, content: &[u8]) {
        let mut request = vec![0; usize::try_from(HEADERS).unwrap()];
        request[4..8].copy_from_slice(&operation.to_ne_bytes());
        request[8..16].copy_from_slice(&9_u64.to_ne_bytes());
        request[40..48].copy_from_slice(&self.handle.to_ne_bytes());
        request[48..56].copy_from_slice(&offset.to_ne_bytes());
        request[56..60].copy_from_slice(&size.to_ne_bytes());
        self.guest.write(DATA, &request);
        self.guest.write(DATA + HEADERS, content);
        let content_size = u64::try_from(content.len()).unwrap();
        let readable = [(DATA, 40), (DATA + 40, 40), (DATA + HEADERS, content_size)];
        let parts = if content.is_empty() { 2 } else { 3 };
        let writable = [(REPLY, 16), (REPLY + 0x1000, 0x1000)];
        self.guest.ask(REQUESTS, &readable[..parts], &writable);
    }

    /// Receives the request for a file, replies with this file, and waits for the device.
    fn pass(&mut self, file: &OwnedFd, grant: u32) {
        self.attach(file, grant);
        assert_eq!(self.guest.answers(REQUESTS, 1)[0].1, 16);
    }

    /// Receives the request for a file, and replies with this file.
    fn attach(&mut self, file: &OwnedFd, grant: u32) {
        assert_eq!(self.kind_of_next_frame(), KINDS[1]);
        self.reply_with_file(file, grant);
    }

    /// Replies to a request with this file.
    fn reply_with_file(&mut self, file: &OwnedFd, grant: u32) {
        let header = [16_u32.to_ne_bytes(), grant.to_ne_bytes()].concat();
        let sent = send_with_files(&self.server, &header, &[file.as_fd()]);
        assert_eq!(sent.unwrap(), 8);
        self.server.write_all(&[0; 16]).unwrap();
    }

    /// Receives a request in the file server, and returns the kind of its frame.
    fn kind_of_next_frame(&mut self) -> u32 {
        let mut kind = [0; 4];
        recv(&self.server, &mut kind, RecvFlags::PEEK).unwrap();
        receive(&mut self.server);
        u32::from_ne_bytes(kind)
    }

    /// Checks that the file server receives the last request, and replies to it.
    fn expect_frame(&mut self, kind: u32) {
        assert_eq!(self.kind_of_next_frame(), kind);
        reply(&mut self.server, &[0; 16]);
        self.guest.answers(REQUESTS, 1);
    }

    /// Returns the error number and the payload in the reply of the device.
    fn result(&mut self) -> (i32, Vec<u8>) {
        let size = self.guest.answers(REQUESTS, 1)[0].1;
        let header = self.guest.read(REPLY, 16);
        let field = |start: usize| header[start..start + 4].try_into().unwrap();
        assert_eq!(u32::from_ne_bytes(field(0)), size);
        assert_eq!(header[8..], 9_u64.to_ne_bytes());
        let payload = usize::try_from(size - 16).unwrap();
        let payload = self.guest.read(REPLY + 0x1000, payload);
        (i32::from_ne_bytes(field(4)), payload)
    }
}

/// Returns the payload of a reply to a write.
fn written(count: u32) -> Vec<u8> {
    [count, 0].map(u32::to_ne_bytes).concat()
}

#[test]
fn the_device_reads_and_writes_a_passed_file() {
    let file = file(b"0123456789");
    let mut sharing = Sharing::with_file(file.try_clone().unwrap(), READS_AND_WRITES);
    sharing.send(READ, 4, 4, &[]);
    assert_eq!(sharing.result(), (0, b"4567".to_vec()));
    sharing.send(READ, 8, 4096, &[]);
    assert_eq!(sharing.result(), (0, b"89".to_vec()));
    sharing.send(READ, 10, 4096, &[]);
    assert_eq!(sharing.result(), (0, Vec::new()));
    sharing.send(WRITE, 8, 4, b"abcd");
    assert_eq!(sharing.result(), (0, written(4)));
    assert_eq!(content_of(&file), b"01234567abcd");
    let activity = sharing.guest.device.activity();
    assert_eq!((activity.requests, activity.failures), (5, 0));
    // The server has received no request.
    sharing.server.set_nonblocking(true).unwrap();
    let error = sharing.server.read(&mut [0]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
}

#[test]
fn a_write_can_take_several_system_calls() {
    const SIZE: u32 = 5 * 0x8000;
    let file = file(&[]);
    let mut sharing = Sharing::with_file(file.try_clone().unwrap(), READS_AND_WRITES);
    sharing.send(WRITE, 5, 4, b"abcd");
    assert_eq!(sharing.result(), (0, written(4)));
    sharing.guest.write(DATA + 56, &SIZE.to_ne_bytes());
    let part: Vec<_> = (0..=250).cycle().take(0x8000).collect();
    sharing.guest.write(DATA + 0x1000, &part);
    let mut readable = vec![(DATA, HEADERS)];
    readable.extend([(DATA + 0x1000, 0x8000); 5]);
    sharing
        .guest
        .ask(REQUESTS, &readable, &[(REPLY, 16), (REPLY + 0x1000, 8)]);
    assert_eq!(sharing.result(), (0, written(SIZE)));
    assert!(content_of(&file)[5..] == part.repeat(5));
}

#[test]
#[cfg(target_os = "linux")]
fn an_interrupted_write_returns_the_written_size() {
    use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};

    // The first system call fills the file, and the second one fails.
    const SIZE: u32 = 0x1_0000;
    let sealed = memfd_create("sealed", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING);
    let sealed = File::from(sealed.unwrap());
    sealed.set_len(SIZE.into()).unwrap();
    fcntl_add_seals(&sealed, SealFlags::GROW).unwrap();
    let mut sharing = Sharing::with_file(sealed, READS_AND_WRITES);
    sharing.send(WRITE, 0, 2 * SIZE, &[]);
    sharing.expect_frame(KINDS[0]);
    let mut readable = vec![(DATA, HEADERS)];
    readable.extend([(DATA + 0x1000, 0x8000); 4]);
    let writable = [(REPLY, 16), (REPLY + 0x1000, 8)];
    sharing.guest.ask(REQUESTS, &readable, &writable);
    assert_eq!(sharing.result(), (0, written(SIZE)));
}

#[test]
fn the_least_recently_used_file_is_closed() {
    /// The maximum number of files of a device.
    const LIMIT: u64 = 64;
    let mut sharing = Sharing::with_file(file(b"0123"), READS);
    for handle in HANDLE + 1..=HANDLE + LIMIT {
        sharing.handle = handle;
        sharing.send(READ, 0, 4, &[]);
        sharing.pass(&file(b"4567").into(), READS);
        // The guest continues to use the file that it opened first.
        sharing.handle = HANDLE;
        sharing.send(READ, 0, 4, &[]);
        assert_eq!(sharing.result(), (0, b"0123".to_vec()));
    }
    // The device has closed the second file, and requests it again.
    sharing.handle = HANDLE + 1;
    sharing.send(READ, 0, 4, &[]);
    sharing.expect_frame(KINDS[1]);
}

#[test]
fn a_file_with_a_reserved_descriptor_is_closed() {
    let worker = Arc::new(SharedDirectory::start_worker("test").unwrap());
    // All descriptors are reserved.
    let descriptors = GuestDescriptors::of_limit(Some(0));
    let mut sharing = Sharing::with_device(shared_directory_of(worker, descriptors));
    let (reader, writer) = pipe().unwrap();
    sharing.send(READ, 0, 4, &[]);
    sharing.pass(&writer.into(), READS);
    // The end of the pipe shows that the device has closed its copy.
    let mut reader = File::from(OwnedFd::from(reader));
    assert_eq!(reader.read(&mut [0]).unwrap(), 0);
    // The server continues to transfer the content.
    sharing.send(READ, 0, 4, &[]);
    sharing.expect_frame(KINDS[1]);
}

#[test]
fn a_failed_transfer_returns_the_error_of_the_host() {
    let read_only = File::open(std::env::current_exe().unwrap()).unwrap();
    let mut sharing = Sharing::with_file(read_only, READS_AND_WRITES);
    sharing.send(WRITE, 0, 4, b"abcd");
    assert_eq!(sharing.result(), (-Errno::BADF.raw_os_error(), Vec::new()));
    sharing.send(READ, u64::MAX, 4, &[]);
    assert_eq!(sharing.result(), (-Errno::INVAL.raw_os_error(), Vec::new()));
}

#[test]
fn a_grant_for_reads_excludes_writes() {
    let file = file(b"0123");
    let mut sharing = Sharing::with_file(file.try_clone().unwrap(), READS);
    sharing.send(WRITE, 0, 4, b"abcd");
    sharing.expect_frame(KINDS[0]);
    sharing.send(READ, 0, 4, &[]);
    assert_eq!(sharing.result(), (0, b"0123".to_vec()));
}

#[test]
fn an_incomplete_write_goes_to_the_server() {
    let mut sharing = Sharing::with_file(file(b"0123"), READS_AND_WRITES);
    sharing.send(WRITE, 0, 5, b"abcd");
    sharing.expect_frame(KINDS[0]);
}

#[test]
fn a_closed_file_is_requested_again() {
    for operation in [RELEASE, INITIALIZE] {
        let mut sharing = Sharing::with_file(file(b"0123"), READS_AND_WRITES);
        sharing.send(operation, 0, 0, &[]);
        sharing.expect_frame(KINDS[0]);
        sharing.send(READ, 0, 4, &[]);
        // The server does not have to pass the file.
        sharing.expect_frame(KINDS[1]);
        sharing.send(READ, 0, 4, &[]);
        sharing.pass(&file(b"4567").into(), READS);
        sharing.send(READ, 0, 4, &[]);
        assert_eq!(sharing.result(), (0, b"4567".to_vec()));
    }
}

/// The server can give the handle to another file after these requests.
#[test]
fn a_file_that_arrives_after_its_end_is_not_used() {
    for end in [RELEASE, INITIALIZE] {
        let mut sharing = Sharing::new();
        sharing.send(READ, 0, 4096, &[]);
        assert_eq!(sharing.kind_of_next_frame(), KINDS[1]);
        // The device sends the second request before the reply to the first one.
        sharing.send(end, 0, 0, &[]);
        assert_eq!(sharing.kind_of_next_frame(), KINDS[0]);
        sharing.reply_with_file(&file(b"old").into(), READS);
        reply(&mut sharing.server, &[0; 16]);
        sharing.guest.answers(REQUESTS, 2);
        sharing.send(READ, 0, 4096, &[]);
        sharing.pass(&file(b"new").into(), READS);
        sharing.send(READ, 0, 4096, &[]);
        assert_eq!(sharing.result(), (0, b"new".to_vec()));
    }
}

#[test]
fn a_file_without_a_known_grant_is_not_used() {
    let mut sharing = Sharing::with_file(file(b"0123"), 0);
    sharing.send(READ, 0, 4, &[]);
    sharing.pass(&file(b"0123").into(), 77);
    sharing.send(READ, 0, 4, &[]);
    sharing.expect_frame(KINDS[1]);
}

#[test]
#[cfg(target_os = "linux")]
fn only_one_file_of_an_incomplete_reply_stays_open() {
    use std::path::Path;
    use std::time::Instant;

    use rustix::fs::{MemfdFlags, memfd_create};

    let name = "attached-to-an-incomplete-reply";
    let attached = memfd_create(name, MemfdFlags::CLOEXEC).unwrap();
    let mut sharing = Sharing::new();
    sharing.send(READ, 0, 4, &[]);
    assert_eq!(sharing.kind_of_next_frame(), KINDS[1]);
    // The header has 8 bytes.
    for _ in 0..7 {
        send_with_files(&sharing.server, &[0], &[attached.as_fd(); 64]).unwrap();
    }
    let is_attached = |link: &Path| link.to_string_lossy().contains(name);
    let open_count = || {
        let descriptors = std::fs::read_dir("/proc/self/fd").unwrap();
        // Other tests can close their files at the same time.
        let links = descriptors.filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok());
        links.filter(|link| is_attached(link)).count()
    };
    // The device receives the messages in this time, but can still be closing their files.
    std::thread::sleep(Duration::from_millis(50));
    let deadline = Instant::now() + Duration::from_secs(10);
    // One descriptor belongs to this test.
    while open_count() > 2 {
        assert!(Instant::now() < deadline, "{} files are open", open_count());
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_stop_publishes_held_requests() {
    // After this many requests, the device tries to hold one until there are more.
    const REQUESTS_BEFORE_HOLD: usize = 2048;
    let worker = Arc::new(Worker::stepped().unwrap());
    let run_until_idle = || while worker.step(Duration::ZERO) != Step::Idle {};
    let (guest, server) =
        shared_directory_of(Arc::clone(&worker), GuestDescriptors::of_limit(None));
    let mut sharing = Sharing {
        guest,
        server,
        handle: HANDLE,
    };
    sharing.send(READ, 0, 4096, &[]);
    run_until_idle();
    sharing.attach(&file(b"0123").into(), READS);
    run_until_idle();
    assert_eq!(sharing.guest.answers(REQUESTS, 1)[0].1, 16);
    for _ in 0..REQUESTS_BEFORE_HOLD {
        sharing.send(READ, 0, 4, &[]);
        run_until_idle();
        assert_eq!(sharing.result(), (0, b"0123".to_vec()));
    }
    sharing.send(READ, 0, 4, &[]);
    worker.step(Duration::ZERO);
    let mut stopping = sharing.guest.device.stop();
    let queues = loop {
        worker.step(Duration::ZERO);
        if let Some(queues) = stopping.wait(Duration::ZERO) {
            break queues;
        }
    };
    assert!(queues.iter().all(|queue| queue.queue.state().is_some()));
    assert_eq!(sharing.result(), (0, b"0123".to_vec()));
}
