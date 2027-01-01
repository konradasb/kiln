//! The messages of a disk server, which is an external program, and reads of a guest between them.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::ops::Range;
use std::os::fd::BorrowedFd;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use arbitrary::{Arbitrary, Unstructured};
use kiln_disk_protocol::{
    Client, DiskServer, Failure, KilnMessage, Part, Pieces, ServerMessage, VERSION,
};
use kiln_event::Event;
use kiln_event_loop::{Step, Worker};
use kiln_served_image::{OnTimeout, Outcome, ServedImage, ServerSettings, Want};
use kiln_test_files::TestDirectory;
use rustix::fs::{MemfdFlags, memfd_create};

use crate::Rest;
use crate::reached::reached;

/// The minimum size of a piece in bytes.
const PIECE: u64 = 4096;

/// The size of the disk in bytes. The last piece is shorter than the others.
const DISK: u64 = 9 * PIECE - 512;

/// A timeout that no input reaches.
const TIMEOUT: Duration = Duration::from_secs(3600);

/// The input.
#[derive(Arbitrary, Debug)]
struct Input {
    /// The answer to `hello`.
    welcome: Welcome,
    /// The actions after a valid answer.
    acts: Rest<Act>,
}

/// The answer to `hello`.
#[derive(Debug)]
enum Welcome {
    /// A valid answer.
    Valid {
        /// The binary logarithm of the piece size in units of 4 KiB. Few pieces are larger than
        /// the disk.
        shift: u8,
    },
    /// An answer with arbitrary numbers.
    Numbers(u32, u64, u64, bool),
    /// An arbitrary packet.
    Packet(Vec<u8>, bool),
}

impl Arbitrary<'_> for Welcome {
    /// Chooses a valid answer in most cases, because nothing follows any other one.
    fn arbitrary(input: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        Ok(match input.int_in_range(0..=15)? {
            0..=13 => Self::Valid {
                shift: input.arbitrary()?,
            },
            14 => Self::Numbers(
                input.arbitrary()?,
                input.arbitrary()?,
                input.arbitrary()?,
                input.arbitrary()?,
            ),
            _ => Self::Packet(input.arbitrary()?, input.arbitrary()?),
        })
    }
}

/// An action of the server or the guest.
#[derive(Debug)]
enum Act {
    /// The server reports ready pieces.
    Ready(u8, u8),
    /// The server reports pieces that it cannot fetch.
    Unavailable(u8, u8, String),
    /// The server reports a range with arbitrary numbers.
    Numbers(u64, u64),
    /// The server reports a failure.
    Fail(String),
    /// The server sends an arbitrary packet.
    Packet(Vec<u8>, bool),
    /// The guest reads this many sectors.
    Read(u8, u8),
    /// The VM is forked, and the server answers the `hello` of the child. The parent ends.
    Fork(Welcome),
}

impl Arbitrary<'_> for Act {
    /// Chooses an action with one byte. Most messages are valid, because Kiln ignores the server
    /// after a violation of the protocol.
    fn arbitrary(input: &mut Unstructured<'_>) -> arbitrary::Result<Self> {
        Ok(match input.int_in_range(0..=31)? {
            0..=9 => Self::Ready(input.arbitrary()?, input.arbitrary()?),
            10..=14 => {
                Self::Unavailable(input.arbitrary()?, input.arbitrary()?, input.arbitrary()?)
            }
            15..=26 => Self::Read(input.arbitrary()?, input.arbitrary()?),
            27 | 28 => Self::Fork(input.arbitrary()?),
            29 => Self::Numbers(input.arbitrary()?, input.arbitrary()?),
            30 => Self::Fail(input.arbitrary()?),
            _ => Self::Packet(input.arbitrary()?, input.arbitrary()?),
        })
    }
}

/// A read of the guest, with its expected result.
struct Read {
    /// The positions in bytes.
    positions: Range<u64>,
    /// The registered read.
    want: Arc<Want>,
    /// The expected result.
    expected: Option<Outcome>,
}

/// The expected state of the image.
struct Model {
    /// The division of the disk.
    pieces: Pieces,
    /// Whether each piece is ready.
    ready: Vec<bool>,
    /// The reads of missing pieces.
    reads: Vec<Read>,
    /// Whether the server has violated the protocol or failed. Kiln ignores its later messages.
    is_over: bool,
}

impl Model {
    /// Returns whether all pieces at these positions are ready.
    fn is_ready(&self, positions: &Range<u64>) -> bool {
        let numbers = index(&self.pieces.around(positions));
        self.ready[numbers].iter().all(|is_ready| *is_ready)
    }

    /// Records a packet of the server.
    fn receive(&mut self, packet: &[u8], has_file: bool) {
        if self.is_over {
            return;
        }
        let message = serde_json::from_slice::<ServerMessage>(packet).ok();
        let is_known = !has_file && message.is_some_and(|message| self.obey(&message).is_some());
        self.is_over = !is_known;
    }

    /// Records a message. Returns `None` for one that ends the connection.
    fn obey(&mut self, message: &ServerMessage) -> Option<()> {
        match *message {
            ServerMessage::Ready(part) => {
                let numbers = index(&self.pieces.numbers(part)?);
                self.ready[numbers].fill(true);
            }
            ServerMessage::Unavailable { position, size, .. } => {
                let numbers = self.pieces.numbers(Part { position, size })?;
                for read in &mut self.reads {
                    let mut wanted = self.pieces.around(&read.positions);
                    let is_affected = wanted
                        .any(|number| numbers.contains(&number) && !self.ready[index_of(number)]);
                    if is_affected && read.expected.is_none() {
                        read.expected = Some(Outcome::Failed);
                    }
                }
            }
            _ => return None,
        }
        Some(())
    }

    /// Compares an image with the model.
    fn check(&mut self, image: &ServedImage) {
        for number in 0..self.pieces.count() {
            let positions = self.pieces.positions(&(number..number + 1));
            assert_eq!(image.is_ready(&positions), self.ready[index_of(number)]);
        }
        for number in 0..self.reads.len() {
            let is_ready = self.is_ready(&self.reads[number].positions);
            let read = &mut self.reads[number];
            if is_ready && read.expected.is_none() {
                read.expected = Some(Outcome::Ready);
            }
            assert_eq!(read.want.outcome(), read.expected);
            match read.expected {
                Some(Outcome::Ready) => reached("a successful read"),
                Some(Outcome::Failed) => reached("a failed read"),
                None => {}
            }
        }
    }
}

/// A VM with a connection to the server.
struct Vm {
    /// The image.
    image: ServedImage,
    /// The worker that maintains the connection.
    worker: Arc<Worker>,
}

impl Vm {
    /// Starts to maintain the connection of an image.
    fn start(image: ServedImage) -> Self {
        let worker = Arc::new(Worker::stepped().unwrap());
        let stop_vm = Box::new(|error| unreachable!("{error}"));
        let connector = Box::new(|_: BorrowedFd<'_>, _: &OsStr| unreachable!("no directory"));
        image
            .start_stepped(Arc::clone(&worker), stop_vm, connector)
            .unwrap();
        let vm = Self { image, worker };
        vm.settle();
        vm
    }

    /// Processes all messages and reads.
    fn settle(&self) {
        while self.worker.step(Duration::ZERO) == Step::Busy {}
    }

    /// Ends the VM, and checks what the server has received from it.
    fn end(self, mut client: Client, pieces: &Pieces) {
        // The connection closes only when the worker drops the task.
        drop(self);
        while let Some(message) = client.receive().unwrap() {
            if let KilnMessage::Want(part) = message {
                assert!(pieces.numbers(part).is_some(), "{part:?}");
            }
        }
    }
}

/// Runs arbitrary messages of a server, and arbitrary reads. A read succeeds only if the server has
/// reported all of its pieces.
pub fn disk_server(data: &[u8]) {
    let Some(input) = crate::input::<Input>(data) else {
        return;
    };
    let cache = File::from(memfd_create("kiln-fuzz", MemfdFlags::CLOEXEC).unwrap());
    cache.set_len(DISK).unwrap();
    let directory = TestDirectory::new("fuzz");
    let Some((image, mut client, pieces)) = connect(&directory, &input.welcome, &cache) else {
        return;
    };
    let mut vm = Vm::start(image);
    let event = Arc::new(Event::new().unwrap());
    let mut model = Model {
        pieces,
        ready: vec![false; index_of(pieces.count())],
        reads: Vec::new(),
        is_over: false,
    };
    for act in &input.acts.0 {
        if let Act::Read(sector, count) = *act {
            let start = u64::from(sector) * 512 % DISK;
            let positions = start..DISK.min(start + (u64::from(count) + 1) * 512);
            model.reads.push(Read {
                want: vm.image.want(&positions, &event),
                positions,
                expected: None,
            });
        } else if let Act::Fork(welcome) = act {
            // A VM without missing pieces needs no server.
            if model.ready.iter().all(|is_ready| *is_ready) {
                continue;
            }
            let child = vm.image.share();
            vm.end(client, &pieces);
            (vm, client) = connect_child(child, welcome, &cache);
            let (packet, has_file) = welcome.packet();
            model.is_over = !has_file || agreed_pieces(&packet) != Some(pieces);
            model.reads.clear();
            if !model.is_over {
                reached("a child with a connection");
            }
        } else if let Some((packet, has_file)) = act.packet(&pieces) {
            let sent = client.send_packet(&packet, has_file.then_some(&cache));
            // Kiln closes the connection after a violation.
            assert!(sent.is_ok() || model.is_over);
            model.receive(&packet, has_file);
        }
        vm.settle();
        model.check(&vm.image);
    }
    vm.end(client, &pieces);
}

/// Connects an image to a server that sends this answer. Returns `None` if the answer is invalid.
fn connect(
    directory: &TestDirectory,
    welcome: &Welcome,
    cache: &File,
) -> Option<(ServedImage, Client, Pieces)> {
    let settings = ServerSettings {
        socket: directory.join("socket"),
        image: "fuzz".to_owned(),
        timeout: TIMEOUT,
        on_timeout: OnTimeout::StopVm,
    };
    let server = DiskServer::listen(&settings.socket).unwrap();
    let connecting = thread::spawn(move || ServedImage::connect(settings));
    let client = server.accept().unwrap();
    let client = answer(client, welcome, cache);
    let image = connecting.join().unwrap().ok();
    let (packet, has_file) = welcome.packet();
    let pieces = agreed_pieces(&packet).filter(|_| has_file);
    assert_eq!(image.is_some(), pieces.is_some());
    Some((image?.0, client, pieces?))
}

/// Starts the child of a forked VM, whose image lacks pieces, and answers its `hello`.
fn connect_child(child: ServedImage, welcome: &Welcome, cache: &File) -> (Vm, Client) {
    // The queue of the previous listener can contain a later connection of the parent.
    let _ = fs::remove_file(child.socket());
    let server = DiskServer::listen(child.socket()).unwrap();
    let vm = Vm::start(child);
    let client = answer(server.accept().unwrap(), welcome, cache);
    vm.settle();
    (vm, client)
}

/// Sends an answer to `hello`.
fn answer(mut client: Client, welcome: &Welcome, cache: &File) -> Client {
    let (packet, has_file) = welcome.packet();
    client
        .send_packet(&packet, has_file.then_some(cache))
        .unwrap();
    client
}

/// Returns the pieces of the disk if this packet is a valid answer to `hello`.
fn agreed_pieces(packet: &[u8]) -> Option<Pieces> {
    match serde_json::from_slice(packet).ok()? {
        ServerMessage::Welcome {
            version: VERSION,
            disk_bytes: DISK,
            piece_bytes,
        } => Pieces::new(DISK, piece_bytes).ok(),
        _ => None,
    }
}

/// Converts the number of a piece to an index.
fn index_of(number: u64) -> usize {
    usize::try_from(number).unwrap()
}

/// Converts the numbers of pieces to indexes.
fn index(numbers: &Range<u64>) -> Range<usize> {
    index_of(numbers.start)..index_of(numbers.end)
}

impl Welcome {
    /// Returns the packet, and whether a file is sent with it.
    fn packet(&self) -> (Vec<u8>, bool) {
        let (version, disk_bytes, piece_bytes, has_file) = match *self {
            Self::Valid { shift } => {
                let shift = if shift < 0xe0 { shift % 4 } else { shift % 13 };
                (VERSION, DISK, PIECE << shift, true)
            }
            Self::Numbers(version, disk_bytes, piece_bytes, has_file) => {
                (version, disk_bytes, piece_bytes, has_file)
            }
            Self::Packet(ref packet, has_file) => return (packet.clone(), has_file),
        };
        let message = ServerMessage::Welcome {
            version,
            disk_bytes,
            piece_bytes,
        };
        (serde_json::to_vec(&message).unwrap(), has_file)
    }
}

impl Act {
    /// Returns the packet of the server, and whether a file is sent with it. An action of the VM
    /// has none.
    fn packet(&self, pieces: &Pieces) -> Option<(Vec<u8>, bool)> {
        let part = |first: u8, count: u8| {
            let first = u64::from(first) % pieces.count();
            let count = u64::from(count) % (pieces.count() - first) + 1;
            pieces.part(&(first..first + count))
        };
        let message = match *self {
            Self::Ready(first, count) => ServerMessage::Ready(part(first, count)),
            Self::Unavailable(first, count, ref message) => {
                let Part { position, size } = part(first, count);
                ServerMessage::Unavailable {
                    position,
                    size,
                    message: message.clone(),
                }
            }
            Self::Numbers(position, size) => ServerMessage::Ready(Part { position, size }),
            Self::Fail(ref message) => ServerMessage::Failed(Failure {
                message: message.clone(),
            }),
            Self::Packet(ref packet, has_file) => return Some((packet.clone(), has_file)),
            Self::Read(..) | Self::Fork(_) => return None,
        };
        Some((serde_json::to_vec(&message).unwrap(), false))
    }
}
