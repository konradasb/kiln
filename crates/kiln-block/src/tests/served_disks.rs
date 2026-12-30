//! Tests of disks whose image a disk server fetches on demand.

use std::sync::mpsc::channel;

use kiln_disk_protocol::{Client, DiskServer, KilnMessage, Part, Pieces, ServerMessage};
use kiln_overlay::WhenNew;

use super::overlays::{COUNT, read_all, write};
use super::*;

/// The size of a piece in bytes and in sectors.
const PIECE: u64 = 4096;
const PIECE_SECTORS: u64 = PIECE / 512;

/// A disk server for one VM. Its cache file is an image that is empty at first.
struct Server {
    image: Image,
    cache: File,
    listener: DiskServer,
    client: Client,
}

impl Server {
    /// Starts a server, and connects a disk to it.
    fn start(method: IoMethod, timeout: Duration, on_timeout: OnTimeout) -> (Self, Disk) {
        let image = Image::with_method(method);
        let cache = File::create(&image.0).unwrap();
        cache.set_len(COUNT * 512).unwrap();
        let socket = image.new_overlay("socket");
        let listener = DiskServer::listen(&socket).unwrap();
        let settings = ServerSettings {
            socket,
            image: "base".to_owned(),
            timeout,
            on_timeout,
        };
        let disk = thread::spawn(move || Disk::from_server(settings, "disk0").unwrap());
        let mut server = Self {
            client: listener.accept().unwrap(),
            listener,
            image,
            cache,
        };
        server.greet();
        (server, disk.join().unwrap())
    }

    fn greet(&mut self) {
        let pieces = Pieces::new(COUNT * 512, PIECE).unwrap();
        let readable = File::open(&self.image.0).unwrap();
        self.client.greet(pieces, &readable).unwrap();
    }

    /// Writes the content of these pieces to the cache file, and reports them.
    fn provide(&mut self, part: Part) {
        let start = usize::try_from(part.position).unwrap();
        let end = start + usize::try_from(part.size).unwrap();
        self.cache
            .write_all_at(&content()[start..end], part.position)
            .unwrap();
        self.client.send(&ServerMessage::Ready(part), None).unwrap();
    }

    /// Returns the range that Kiln wants next.
    fn wanted(&mut self) -> Part {
        match self.client.receive().unwrap() {
            Some(KilnMessage::Want(part)) => part,
            other => unreachable!("{other:?}"),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.image.new_overlay("socket"));
    }
}

/// Returns the range of this number of pieces.
fn pieces(first: u64, count: u64) -> Part {
    Part {
        position: first * PIECE,
        size: count * PIECE,
    }
}

/// Starts the device with a queue for each worker. A read that exceeds the timeout does not stop
/// the VM.
pub(super) fn start(disk: Disk, method: IoMethod, queue_count: usize) -> Guest {
    disk.start_fetching(|_, error| unreachable!("{error}"), &rings())
        .unwrap();
    let workers = (0..queue_count).map(|_| Arc::new(Worker::start("test").unwrap()));
    let block = Block::new(
        workers.collect(),
        disk,
        method,
        rings(),
        RateLimits::default(),
    )
    .unwrap();
    Guest::start(block, FEATURE_FLUSH | FEATURE_SEVERAL_QUEUES)
}

/// Returns the address of the memory for a request. No other request in flight uses it.
fn slot(number: u64) -> u64 {
    DATA + 0x1_0000 + number * 0x4000
}

/// Submits a read of `size` bytes without waiting for it.
fn begin_read(guest: &mut Guest, queue: usize, number: u64, sector: u64, size: u64) {
    let address = slot(number);
    guest.write(address, &[&[0; 8][..], &sector.to_le_bytes()].concat());
    guest.write(address + 0xfff, &[0xff]);
    let data = (address + 0x1000, size);
    guest.ask(queue, &[(address, 16)], &[data, (address + 0xfff, 1)]);
}

/// Returns the status and the first byte of each sector of a read.
fn result(guest: &Guest, number: u64, size: usize) -> (u8, Vec<u8>) {
    let data = guest.read(slot(number) + 0x1000, size);
    let sectors = data.chunks(SECTOR).map(|sector| sector[0]);
    (guest.read(slot(number) + 0xfff, 1)[0], sectors.collect())
}

#[test]
fn a_read_waits_only_for_its_own_pieces() {
    for method in METHODS {
        let (mut server, disk) = Server::start(*method, DEADLINE, OnTimeout::FailRead);
        let mut guest = start(disk, *method, 1);
        assert_ne!(guest.device.features() & FEATURE_READ_ONLY, 0);
        // The read begins in one piece, and ends in the next one.
        begin_read(&mut guest, 0, 0, PIECE_SECTORS - 1, 1024);
        assert_eq!(server.wanted(), pieces(0, 2));
        server.provide(pieces(3, 1));
        begin_read(&mut guest, 0, 1, 3 * PIECE_SECTORS, 512);
        guest.answers(0, 1);
        assert_eq!(result(&guest, 1, 512), (DONE, vec![24]));
        assert_eq!(result(&guest, 0, 0).0, 0xff);
        server.provide(pieces(0, 2));
        guest.answers(0, 1);
        assert_eq!(result(&guest, 0, 1024), (DONE, vec![7, 8]));
        server.provide(pieces(0, COUNT / PIECE_SECTORS));
        assert!(read_all(&mut guest) == content());
    }
}

#[test]
fn writes_do_not_wait_for_the_server() {
    let (mut server, disk) = Server::start(IoMethod::IoUring, DEADLINE, OnTimeout::FailRead);
    let overlay = server.image.overlay();
    let disk = disk.with_overlay(&overlay, &[], WhenNew::Create).unwrap();
    let mut guest = start(disk, IoMethod::IoUring, 1);
    write(&mut guest, 1, 0xaa);
    write(&mut guest, 2, 0xbb);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
    // The guest has written these sectors, so their piece is not needed.
    begin_read(&mut guest, 0, 0, 1, 1024);
    guest.answers(0, 1);
    assert_eq!(result(&guest, 0, 1024), (DONE, vec![0xaa, 0xbb]));
    begin_read(&mut guest, 0, 0, 0, 2048);
    assert_eq!(server.wanted(), pieces(0, 1));
    // A write during the fetch is newer than the fetched data.
    write(&mut guest, 3, 0xcc);
    server.provide(pieces(0, 1));
    guest.answers(0, 1);
    assert_eq!(result(&guest, 0, 2048), (DONE, vec![0, 0xaa, 0xbb, 0xcc]));
}

#[test]
fn a_missing_piece_fails_the_read_but_not_the_disk() {
    let timeout = Duration::from_millis(100);
    let (mut server, disk) = Server::start(IoMethod::IoUring, timeout, OnTimeout::FailRead);
    let mut guest = start(disk, IoMethod::IoUring, 1);
    begin_read(&mut guest, 0, 0, 0, 512);
    guest.answers(0, 1);
    assert_eq!(result(&guest, 0, 0).0, FAILED);
    assert_eq!(guest.device.activity().failures, 1);
    assert_eq!(server.wanted(), pieces(0, 1));
    server.provide(pieces(0, 1));
    begin_read(&mut guest, 0, 1, 1, 512);
    guest.answers(0, 1);
    assert_eq!(result(&guest, 1, 512), (DONE, vec![1]));
}

#[test]
fn a_late_read_can_stop_the_vm() {
    let timeout = Duration::from_millis(50);
    let (server, disk) = Server::start(IoMethod::IoUring, timeout, OnTimeout::StopVm);
    let (sender, stops) = channel();
    let expected = server.image.new_overlay("socket");
    let stop_vm = move |socket: &Path, error| {
        assert_eq!(socket, expected);
        sender.send(error).unwrap();
    };
    disk.start_fetching(stop_vm, &rings()).unwrap();
    let workers = vec![Arc::new(Worker::start("test").unwrap())];
    let block = Block::new(
        workers,
        disk,
        IoMethod::IoUring,
        rings(),
        RateLimits::default(),
    )
    .unwrap();
    let mut guest = Guest::start(block, FEATURE_FLUSH);
    begin_read(&mut guest, 0, 0, 0, 512);
    let error = stops.recv_timeout(DEADLINE).unwrap().to_string();
    assert!(error.contains("did not provide 4KiB"), "{error}");
    // The guest sees no error.
    assert_eq!(result(&guest, 0, 0).0, 0xff);
}

#[test]
fn every_queue_receives_its_own_reads() {
    let (mut server, disk) = Server::start(IoMethod::IoUring, DEADLINE, OnTimeout::FailRead);
    let mut guest = start(disk, IoMethod::IoUring, 3);
    for (queue, number) in [(0, 0), (1, 1), (2, 2)] {
        begin_read(&mut guest, queue, number, number * PIECE_SECTORS, 512);
        assert_eq!(server.wanted(), pieces(number, 1));
    }
    for (queue, number, value) in [(2, 2, 16), (0, 0, 0), (1, 1, 8)] {
        server.provide(pieces(number, 1));
        guest.answers(queue, 1);
        assert_eq!(result(&guest, number, 512), (DONE, vec![value]));
    }
}

#[test]
fn a_stopping_device_completes_its_reads_first() {
    let (mut server, disk) = Server::start(IoMethod::IoUring, DEADLINE, OnTimeout::FailRead);
    let mut guest = start(disk, IoMethod::IoUring, 1);
    begin_read(&mut guest, 0, 0, 0, 512);
    assert_eq!(server.wanted(), pieces(0, 1));
    let mut stopping = guest.device.stop();
    server.provide(pieces(0, 1));
    guest.resume(stopping.wait(DEADLINE).unwrap());
    guest.answers(0, 1);
    assert_eq!(result(&guest, 0, 512), (DONE, vec![0]));
}

#[test]
fn a_reset_does_not_wait_for_the_server() {
    // The reset can begin while the device is stopping already.
    for is_stopping in [false, true] {
        let (mut server, disk) = Server::start(IoMethod::IoUring, DEADLINE, OnTimeout::FailRead);
        let overlay = server.image.overlay();
        let disk = disk.with_overlay(&overlay, &[], WhenNew::Create).unwrap();
        let mut guest = start(disk, IoMethod::IoUring, 1);
        write(&mut guest, 1, 0xaa);
        begin_read(&mut guest, 0, 0, PIECE_SECTORS, 512);
        assert_eq!(server.wanted(), pieces(1, 1));
        let queues = if is_stopping {
            let mut stopping = guest.device.stop();
            assert!(stopping.wait(Duration::from_millis(50)).is_none());
            guest.device.abandon_requests();
            stopping.wait(DEADLINE).unwrap()
        } else {
            guest.device.abandon_requests();
            guest.device.stop().wait(DEADLINE).unwrap()
        };
        // The new session is that of another driver, whose reads wait again.
        guest.resume(queues);
        begin_read(&mut guest, 0, 1, 2 * PIECE_SECTORS, 512);
        assert_eq!(server.wanted(), pieces(2, 1));
        server.provide(pieces(1, 2));
        guest.answers(0, 1);
        assert_eq!(result(&guest, 1, 512), (DONE, vec![16]));
        assert_eq!(result(&guest, 0, 0).0, 0xff);
    }
}

#[test]
fn a_fork_has_its_own_connection() {
    let (mut server, disk) = Server::start(IoMethod::IoUring, DEADLINE, OnTimeout::FailRead);
    let parent = start(disk, IoMethod::IoUring, 1);
    server.provide(pieces(0, 1));
    let child = parent.device.share_disk(None).unwrap();
    let mut child = start(child, IoMethod::IoUring, 1);
    server.client = server.listener.accept().unwrap();
    server.greet();
    drop(parent);
    begin_read(&mut child, 0, 0, PIECE_SECTORS, 512);
    assert_eq!(server.wanted(), pieces(1, 1));
    server.provide(pieces(1, 1));
    child.answers(0, 1);
    assert_eq!(result(&child, 0, 512), (DONE, vec![8]));
}

#[test]
fn a_broken_device_does_not_wait_for_the_server() {
    let (mut server, disk) = Server::start(IoMethod::IoUring, DEADLINE, OnTimeout::FailRead);
    let mut guest = start(disk, IoMethod::IoUring, 1);
    begin_read(&mut guest, 0, 0, 0, 512);
    assert_eq!(server.wanted(), pieces(0, 1));
    // The header is not in RAM.
    guest.ask(0, &[(1 << 40, 16)], &[(DATA + 0xfff, 1)]);
    guest.wait_until_broken();
    let started = Instant::now();
    assert_eq!(guest.stop().len(), 1);
    assert!(started.elapsed() < DEADLINE / 2);
    assert_eq!(result(&guest, 0, 0).0, 0xff);
}
