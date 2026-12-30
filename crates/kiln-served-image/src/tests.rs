//! Tests with a server in the same thread and a worker without a thread.

mod early_reads;

use std::fs::File;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;
use std::{env, fs, process, thread};

use kiln_disk_protocol::{Client, DiskServer, KilnMessage, Part, ServerMessage, greet};
use kiln_event_loop::Step;
use kiln_message_socket::connect_now;
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::io::ioctl_fionbio;
use vmm_sys_util::eventfd::EFD_NONBLOCK;

use super::*;

const PIECE: u64 = 4096;
const COUNT: u64 = 8;
const LONG: Duration = Duration::from_secs(60);

/// A server, its cache file, and an image whose connection a stepped worker maintains.
struct Lab {
    path: PathBuf,
    server: DiskServer,
    cache: File,
    client: Client,
    worker: Arc<Worker>,
    image: ServedImage,
    stops: Receiver<ServerError>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn pieces() -> Pieces {
    Pieces::new(COUNT * PIECE, PIECE).unwrap()
}

fn cache_file(size: u64) -> File {
    let file = File::from(memfd_create("cache", MemfdFlags::CLOEXEC).unwrap());
    file.set_len(size).unwrap();
    file
}

fn socket_path() -> PathBuf {
    static LAST: AtomicU32 = AtomicU32::new(0);
    let number = LAST.fetch_add(1, Ordering::Relaxed);
    env::temp_dir().join(format!("kiln-served-image-{}-{number}", process::id()))
}

fn part(numbers: Range<u64>) -> Part {
    pieces().part(&numbers)
}

fn event() -> Arc<EventFd> {
    Arc::new(EventFd::new(EFD_NONBLOCK).unwrap())
}

/// Returns the connector of an image that connects to its server itself.
fn no_connector() -> SocketConnector {
    Box::new(|_, _| unreachable!("the image has no directory"))
}

/// Opens the directory of a socket.
fn directory_of(socket: &Path) -> OwnedFd {
    File::open(socket.parent().unwrap()).unwrap().into()
}

fn settings(socket: &Path) -> ServerSettings {
    ServerSettings {
        socket: socket.to_owned(),
        image: "debian".to_owned(),
        timeout: LONG,
        on_timeout: OnTimeout::FailRead,
    }
}

impl Lab {
    fn new(timeout: Duration, on_timeout: OnTimeout) -> Self {
        let path = socket_path();
        let server = DiskServer::listen(&path).unwrap();
        let cache = cache_file(COUNT * PIECE);
        let settings = ServerSettings {
            socket: path.clone(),
            image: "debian".to_owned(),
            timeout,
            on_timeout,
        };
        let connecting = thread::spawn(move || ServedImage::connect(settings).unwrap().0);
        let mut client = server.accept().unwrap();
        assert_eq!(client.greet(pieces(), &cache).unwrap(), "debian");
        let image = connecting.join().unwrap();
        let worker = Arc::new(Worker::stepped().unwrap());
        let (sender, stops) = channel();
        let stop_vm = Box::new(move |error| sender.send(error).unwrap());
        image
            .start_stepped(Arc::clone(&worker), stop_vm, no_connector())
            .unwrap();
        Self {
            path,
            server,
            cache,
            client,
            worker,
            image,
            stops,
        }
    }

    /// Runs the task until it has no more work.
    fn run(&self) {
        while self.worker.step(Duration::ZERO) == Step::Busy {}
    }

    /// Registers a read of these pieces, and runs the task.
    fn want(&self, numbers: Range<u64>, event: &Arc<EventFd>) -> Arc<Want> {
        let want = self.image.want(&pieces().positions(&numbers), event);
        self.run();
        want
    }

    fn say(&mut self, message: &ServerMessage) {
        self.client.send(message, None).unwrap();
        self.run();
    }

    fn unavailable(&mut self, numbers: Range<u64>) {
        let Part { position, size } = part(numbers);
        self.say(&ServerMessage::Unavailable {
            position,
            size,
            message: "gone".to_owned(),
        });
    }

    /// Returns the range that Kiln wants next.
    fn wanted(&mut self) -> Part {
        match self.client.receive().unwrap() {
            Some(KilnMessage::Want(part)) => part,
            other => unreachable!("{other:?}"),
        }
    }

    /// Closes the connection of the server.
    fn disconnect(&mut self) {
        let unused = File::open("/dev/null").unwrap();
        self.client = Client::from(OwnedFd::from(unused));
    }

    /// Accepts the next connection of the task.
    fn accept(&self) -> Client {
        let server = &self.server;
        thread::scope(|scope| {
            let accepted = scope.spawn(|| server.accept().unwrap());
            while !accepted.is_finished() {
                self.worker.step(Duration::from_millis(10));
            }
            accepted.join().unwrap()
        })
    }

    /// Accepts the next connection of the task, and offers this file.
    fn accept_again(&mut self, cache: &File) {
        self.client = self.accept();
        self.client.greet(pieces(), cache).unwrap();
        self.run();
    }
}

#[test]
fn a_read_waits_until_its_pieces_are_ready() {
    let mut lab = Lab::new(LONG, OnTimeout::FailRead);
    lab.say(&ServerMessage::Ready(part(0..2)));
    assert!(lab.image.is_ready(&(0..2 * PIECE)));
    assert!(!lab.image.is_ready(&(2 * PIECE - 512..2 * PIECE + 512)));
    let event = event();
    let want = lab.want(1..4, &event);
    assert_eq!(lab.wanted(), part(2..4));
    lab.say(&ServerMessage::Ready(part(2..3)));
    assert_eq!(want.outcome(), None);
    assert!(event.read().is_err());
    lab.say(&ServerMessage::Ready(part(3..4)));
    assert_eq!(want.outcome(), Some(Outcome::Ready));
    assert_eq!(event.read().unwrap(), 1);
}

#[test]
fn a_piece_is_requested_once_per_connection() {
    let mut lab = Lab::new(LONG, OnTimeout::FailRead);
    let event = event();
    let first = lab.want(0..2, &event);
    let second = lab.want(1..3, &event);
    let third = lab.want(0..1, &event);
    let last = lab.want(7..8, &event);
    let wanted = [lab.wanted(), lab.wanted(), lab.wanted()];
    assert_eq!(wanted, [part(0..2), part(2..3), part(7..8)]);
    lab.say(&ServerMessage::Ready(part(0..3)));
    for want in [first, second, third] {
        assert_eq!(want.outcome(), Some(Outcome::Ready));
    }
    assert_eq!(last.outcome(), None);
}

#[test]
fn an_unavailable_piece_fails_only_the_reads_that_need_it() {
    let mut lab = Lab::new(LONG, OnTimeout::FailRead);
    let event = event();
    let (affected, other) = (lab.want(2..4, &event), lab.want(5..6, &event));
    lab.unavailable(3..5);
    assert_eq!(affected.outcome(), Some(Outcome::Failed));
    assert_eq!(other.outcome(), None);
    assert_eq!([lab.wanted(), lab.wanted()], [part(2..4), part(5..6)]);
    // Another read requests the piece again. A ready piece stays ready.
    let again = lab.want(3..4, &event);
    assert_eq!(lab.wanted(), part(3..4));
    lab.say(&ServerMessage::Ready(part(3..4)));
    lab.unavailable(3..4);
    assert_eq!(again.outcome(), Some(Outcome::Ready));
    assert!(lab.image.is_ready(&(3 * PIECE..4 * PIECE)));
}

#[test]
fn a_restarted_server_receives_the_open_requests_again() {
    let mut lab = Lab::new(LONG, OnTimeout::FailRead);
    let event = event();
    lab.say(&ServerMessage::Ready(part(0..1)));
    let want = lab.want(4..6, &event);
    assert_eq!(lab.wanted(), part(4..6));
    let cache = lab.cache.try_clone().unwrap();
    // The new server uses another file, so Kiln leaves it.
    lab.disconnect();
    lab.accept_again(&cache_file(COUNT * PIECE));
    let answer = lab.client.receive().unwrap();
    assert!(matches!(answer, Some(KilnMessage::Failed(_))), "{answer:?}");
    lab.accept_again(&cache);
    assert_eq!(lab.wanted(), part(4..6));
    assert!(lab.image.is_ready(&(0..PIECE)));
    lab.say(&ServerMessage::Ready(part(4..6)));
    assert_eq!(want.outcome(), Some(Outcome::Ready));
}

#[test]
fn a_violation_ends_the_connection_but_not_the_reads() {
    let ready = |position, size| ServerMessage::Ready(Part { position, size });
    let second_welcome = ServerMessage::Welcome {
        version: 1,
        disk_bytes: COUNT * PIECE,
        piece_bytes: PIECE,
    };
    let unexpected = cache_file(0);
    for (message, file) in [
        (ready(1, PIECE), None),
        (ready(0, COUNT * PIECE + PIECE), None),
        (ready(0, 0), None),
        (ready(0, PIECE), Some(&unexpected)),
        (second_welcome, None),
    ] {
        let mut lab = Lab::new(LONG, OnTimeout::FailRead);
        let want = lab.want(0..1, &event());
        assert_eq!(lab.wanted(), part(0..1));
        lab.client.send(&message, file).unwrap();
        lab.run();
        let answer = lab.client.receive().unwrap();
        assert!(matches!(answer, Some(KilnMessage::Failed(_))), "{answer:?}");
        assert!(lab.client.receive().unwrap().is_none());
        let cache = lab.cache.try_clone().unwrap();
        lab.accept_again(&cache);
        assert_eq!(lab.wanted(), part(0..1));
        assert_eq!(want.outcome(), None);
    }
}

#[test]
fn a_server_that_does_not_answer_is_left() {
    let mut lab = Lab::new(Duration::from_millis(50), OnTimeout::FailRead);
    let cache = lab.cache.try_clone().unwrap();
    lab.disconnect();
    let mut silent = lab.accept();
    // The next connection shows that the task does not wait forever.
    lab.accept_again(&cache);
    assert!(matches!(
        silent.receive().unwrap(),
        Some(KilnMessage::Hello { .. })
    ));
    assert!(silent.receive().unwrap().is_none());
    lab.say(&ServerMessage::Ready(part(0..1)));
    assert!(lab.image.is_ready(&(0..PIECE)));
}

#[test]
fn an_abandoned_read_is_not_requested_again() {
    let mut lab = Lab::new(LONG, OnTimeout::FailRead);
    let event = event();
    let abandoned = lab.want(0..1, &event);
    let kept = lab.want(2..3, &event);
    assert_eq!([lab.wanted(), lab.wanted()], [part(0..1), part(2..3)]);
    drop(abandoned);
    let cache = lab.cache.try_clone().unwrap();
    lab.disconnect();
    lab.accept_again(&cache);
    assert_eq!(lab.wanted(), part(2..3));
    lab.say(&ServerMessage::Ready(part(0..3)));
    assert_eq!(kept.outcome(), Some(Outcome::Ready));
}

#[test]
fn a_late_read_fails_or_stops_the_vm() {
    const SHORT: Duration = Duration::from_millis(50);
    let lab = Lab::new(SHORT, OnTimeout::FailRead);
    let own = event();
    let want = lab.want(0..1, &own);
    assert_eq!(want.outcome(), None);
    while want.outcome().is_none() {
        lab.worker.step(Duration::from_millis(10));
    }
    assert_eq!(want.outcome(), Some(Outcome::Failed));
    assert!(want.since.elapsed() >= SHORT);
    assert!(lab.stops.try_recv().is_err());

    let lab = Lab::new(SHORT, OnTimeout::StopVm);
    // The second read is one of the VM after another start.
    for _ in 0..2 {
        let want = lab.want(6..8, &own);
        let started = Instant::now();
        let error = loop {
            lab.worker.step(Duration::from_millis(10));
            if let Ok(error) = lab.stops.try_recv() {
                break error.to_string();
            }
            assert!(started.elapsed() < LONG, "the VM does not stop");
        };
        lab.worker.step(2 * SHORT);
        assert!(lab.stops.try_recv().is_err());
        assert_eq!(want.outcome(), None);
        assert!(error.contains("8KiB at position 24576"), "{error}");
    }
}

#[test]
fn a_shared_image_has_the_ready_pieces_and_its_own_connection() {
    let mut lab = Lab::new(LONG, OnTimeout::FailRead);
    lab.say(&ServerMessage::Ready(part(0..1)));
    let child = lab.image.share();
    lab.say(&ServerMessage::Ready(part(1..2)));
    assert!(child.is_ready(&(0..PIECE)));
    assert!(!child.is_ready(&(PIECE..2 * PIECE)));
    let own = event();
    // The read precedes the start of the connection.
    let want = child.want(&(PIECE..2 * PIECE), &own);
    lab.image = child;
    let stop_vm = Box::new(|error| unreachable!("{error}"));
    lab.image
        .start_stepped(Arc::clone(&lab.worker), stop_vm, no_connector())
        .unwrap();
    let cache = lab.cache.try_clone().unwrap();
    lab.accept_again(&cache);
    assert_eq!(lab.wanted(), part(1..2));
    lab.say(&ServerMessage::Ready(part(1..2)));
    assert_eq!(want.outcome(), Some(Outcome::Ready));
}

#[test]
fn a_complete_image_needs_no_server() {
    let mut lab = Lab::new(LONG, OnTimeout::FailRead);
    lab.say(&ServerMessage::Ready(part(0..COUNT)));
    fs::remove_file(&lab.path).unwrap();
    lab.disconnect();
    assert_eq!(lab.worker.step(Duration::from_millis(250)), Step::Busy);
    lab.run();
    // There is no attempt to connect.
    assert_eq!(lab.worker.step(Duration::from_millis(250)), Step::Idle);
    assert!(lab.image.is_ready(&(0..COUNT * PIECE)));
}

#[test]
fn an_unusable_offer_is_refused() {
    let welcome = |version, disk_bytes, piece_bytes| ServerMessage::Welcome {
        version,
        disk_bytes,
        piece_bytes,
    };
    let size = COUNT * PIECE;
    let failed = kiln_disk_protocol::Failure {
        message: "no such image".to_owned(),
    };
    for (message, file, reason) in [
        (welcome(2, size, PIECE), true, "version"),
        (welcome(1, size, PIECE), false, "without a file"),
        (welcome(1, size, 1000), true, "power of two"),
        (welcome(1, 2 * size, PIECE), true, "has a size of 32KiB"),
        (ServerMessage::Ready(part(0..1)), false, "not `welcome`"),
        (ServerMessage::Failed(failed), false, "no such image"),
    ] {
        let path = socket_path();
        let server = DiskServer::listen(&path).unwrap();
        let settings = ServerSettings {
            socket: path.clone(),
            image: String::new(),
            timeout: LONG,
            on_timeout: OnTimeout::FailRead,
        };
        let connecting = thread::spawn(move || ServedImage::connect(settings).unwrap_err());
        let mut client = server.accept().unwrap();
        client.receive().unwrap();
        let cache = file.then(|| cache_file(size));
        client.send(&message, cache.as_ref()).unwrap();
        let error = connecting.join().unwrap().to_string();
        assert!(error.contains(reason), "{error}");
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn a_passed_connection_is_replaced_through_the_directory() {
    let mut lab = Lab::new(LONG, OnTimeout::FailRead);
    let greeting = {
        let path = lab.path.clone();
        thread::spawn(move || greet(&path, "debian", LONG).unwrap())
    };
    let mut client = lab.server.accept().unwrap();
    client.greet(pieces(), &lab.cache).unwrap();
    // The messages after the answer wait in the socket.
    let ready = ServerMessage::Ready(part(0..1));
    client.send(&ready, None).unwrap();
    let files = ServerFiles {
        connection: greeting.join().unwrap(),
        directory: directory_of(&lab.path),
    };
    let (image, _) = ServedImage::from_files(settings(&lab.path), files).unwrap();
    lab.client = client;
    lab.image = image;

    let (sender, names) = channel();
    let path = lab.path.clone();
    let connector = Box::new(move |directory: BorrowedFd<'_>, name: &OsStr| {
        assert!(
            File::from(directory.try_clone_to_owned()?)
                .metadata()?
                .is_dir()
        );
        sender.send(name.to_owned()).unwrap();
        connect_now(&path)
    });
    let stop_vm = Box::new(|error| unreachable!("{error}"));
    lab.image
        .start_stepped(Arc::clone(&lab.worker), stop_vm, connector)
        .unwrap();
    let want = lab.want(1..2, &event());
    assert!(lab.image.is_ready(&(0..PIECE)));
    assert_eq!(lab.wanted(), part(1..2));
    assert!(names.try_recv().is_err());

    lab.disconnect();
    let cache = lab.cache.try_clone().unwrap();
    lab.accept_again(&cache);
    assert_eq!(names.recv().unwrap(), lab.path.file_name().unwrap());
    assert_eq!(lab.wanted(), part(1..2));
    lab.say(&ServerMessage::Ready(part(1..2)));
    assert_eq!(want.outcome(), Some(Outcome::Ready));
    // A forked VM needs the directory too.
    assert!(lab.image.share().directory().is_some());
}

#[test]
fn unusable_files_are_refused_without_a_wait() {
    let lab = Lab::new(LONG, OnTimeout::FailRead);
    let refuse = |connection: OwnedFd, directory: OwnedFd| {
        let files = ServerFiles {
            connection,
            directory,
        };
        ServedImage::from_files(settings(&lab.path), files).unwrap_err()
    };
    let silent = || connect_now(&lab.path).unwrap();
    let error = refuse(silent(), directory_of(&lab.path));
    assert!(matches!(error, ServerError::NotGreeted), "{error}");
    let error = refuse(silent(), cache_file(PIECE).into());
    assert!(matches!(error, ServerError::NotADirectory), "{error}");
    // A read from a blocking socket could wait without end.
    let blocking = silent();
    ioctl_fionbio(&blocking, false).unwrap();
    let error = refuse(blocking, directory_of(&lab.path));
    assert!(matches!(error, ServerError::NotGreeted), "{error}");
}
