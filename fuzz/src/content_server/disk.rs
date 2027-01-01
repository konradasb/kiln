//! VMs that share the image of a disk.

use std::collections::BTreeSet;
use std::fs::File;
use std::num::NonZeroUsize;
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arbitrary::Arbitrary;
use kiln_content_server::disk::{DiskSource, Image, ImageSettings, Server};
use kiln_content_server::{Cancellation, ServerError, SourceError};
use kiln_disk_protocol::{Failure, KilnMessage, Part, Pieces, ServerMessage, VERSION};

use super::{Effect, PAGE_SIZE, content, file_with, has_bit, message_in, packet_of};

/// The number of pieces.
const COUNT: u64 = 11;

/// The size of the disk in bytes. The last piece is shorter than the others.
const DISK: u64 = COUNT * PAGE_SIZE - 512;

/// The name of the only image.
const IMAGE: &str = "fuzz";

/// The duration of a slow fetch.
const SLOWNESS: Duration = Duration::from_millis(1);

/// The maximum number of connections, each of which needs several threads.
const MAX_CONNECTIONS: usize = 4;

/// The process of a VM.
type Vm = super::Vm<ServerMessage>;

/// The image and the connections of the attacker.
#[derive(Arbitrary, Debug)]
pub(super) struct Input {
    /// The pieces that the cache file already contains, as bits.
    ready: u16,
    /// The pieces whose first fetch fails.
    failing: u16,
    /// The pieces whose first fetch is slow.
    slow: u16,
    /// The pieces to prefetch.
    ahead: Vec<u8>,
    /// The number of pieces that the server prefetches after each request.
    read_ahead: u8,
    /// The number of concurrent fetches, minus one.
    parallel: u8,
    /// Whether the other VM connects before the attacker. Otherwise the image is unused between
    /// the connections.
    is_shared: bool,
    /// The consecutive connections of the attacker.
    connections: Vec<Connection>,
}

/// A connection of the attacker.
#[derive(Arbitrary, Debug)]
struct Connection {
    /// The first message, which is usually valid.
    hello: Option<Action>,
    /// The later actions.
    actions: Vec<Action>,
}

/// An action of the attacker.
#[derive(Arbitrary, Debug)]
enum Action {
    /// Requests some of the pieces.
    Want(u8, u8),
    /// Requests a range with arbitrary numbers.
    Numbers(u64, u64),
    /// Receives the messages that have arrived.
    Receive,
    /// Sends `hello` with these versions, and the name of the image or another one.
    Hello(Vec<u32>, Option<String>),
    /// Reports a failure.
    Fail(String),
    /// Sends arbitrary bytes, optionally with a file.
    Send(Vec<u8>, bool),
}

impl Action {
    /// Returns the packet, and whether a file is sent with it.
    fn packet(&self, pieces: &Pieces) -> Option<(Vec<u8>, bool)> {
        let message = match *self {
            Self::Want(first, count) => {
                let first = u64::from(first) % COUNT;
                let count = u64::from(count) % (COUNT - first) + 1;
                KilnMessage::Want(pieces.part(&(first..first + count)))
            }
            Self::Numbers(position, size) => KilnMessage::Want(Part { position, size }),
            Self::Receive => return None,
            Self::Hello(ref versions, ref image) => KilnMessage::Hello {
                versions: versions.clone(),
                image: image.as_deref().unwrap_or(IMAGE).to_owned(),
            },
            Self::Fail(ref message) => KilnMessage::Failed(Failure {
                message: message.clone(),
            }),
            Self::Send(ref packet, has_file) => return Some((packet.clone(), has_file)),
        };
        Some((packet_of(&message), false))
    }
}

/// The content of the image, which the server fetches.
struct Source {
    /// The pieces that the cache file already contains, as bits.
    ready: u16,
    /// The pieces whose next fetch fails.
    failing: AtomicU16,
    /// The pieces whose next fetch is slow.
    slow: AtomicU16,
    /// The fetched pieces.
    fetched: Mutex<Vec<u64>>,
    /// The pieces that a guest has waited for.
    waited: Mutex<Vec<u64>>,
}

impl DiskSource for Source {
    fn fetch(&self, piece: u64, cancellation: &Cancellation) -> Result<Vec<u8>, SourceError> {
        if take_bit(&self.slow, piece) && cancellation.wait(SLOWNESS) {
            return Err("cancelled".into());
        }
        if take_bit(&self.failing, piece) {
            return Err("unavailable\n".into());
        }
        // The server handles a panic in this function, so the list is checked later.
        self.fetched.lock().unwrap().push(piece);
        let mut content = content([piece]);
        content.truncate(if piece == COUNT - 1 { 4096 - 512 } else { 4096 });
        Ok(content)
    }

    fn is_ready(&self, piece: u64) -> bool {
        has_bit(self.ready, piece)
    }

    fn waited(&self, piece: u64) {
        self.waited.lock().unwrap().push(piece);
    }
}

/// Clears the bit of a piece, and returns whether it was set.
fn take_bit(bits: &AtomicU16, piece: u64) -> bool {
    let bit = 1_u16 << piece;
    bits.fetch_and(!bit, Ordering::Relaxed) & bit != 0
}

/// Runs the connections of an attacker. The server fetches each piece once, reports it only if the
/// cache file contains it, and then provides another VM with the whole disk.
pub(super) fn run(input: &Input) {
    let source = Arc::new(Source {
        ready: input.ready,
        failing: input.failing.into(),
        slow: input.slow.into(),
        fetched: Mutex::default(),
        waited: Mutex::default(),
    });
    let mut complete = content(0..COUNT);
    complete.truncate(usize::try_from(DISK).unwrap());
    let image = image(input, &source, &complete);
    let attack_all = || {
        for connection in input.connections.iter().take(MAX_CONNECTIONS) {
            connect(&image, |vm| attack(vm, connection));
        }
    };
    if !input.is_shared {
        attack_all();
    }
    connect(&image, |vm| {
        let file = greet(vm);
        if input.is_shared {
            attack_all();
        }
        load(vm);
        let mut loaded = vec![0; complete.len()];
        file.read_exact_at(&mut loaded, 0).unwrap();
        assert!(loaded == complete, "the disk has the wrong content");
        Effect::Continues
    });
    for pieces in [&source.fetched, &source.waited] {
        let pieces = pieces.lock().unwrap();
        let unique: BTreeSet<_> = pieces.iter().copied().collect();
        assert_eq!(unique.len(), pieces.len(), "{pieces:?}");
        let is_missing = |piece: &u64| *piece < COUNT && !has_bit(input.ready, *piece);
        assert!(unique.iter().all(is_missing), "{pieces:?}");
    }
}

/// Creates the image. Its cache file contains the pieces that are ready.
fn image(input: &Input, source: &Arc<Source>, complete: &[u8]) -> Image {
    let cache = file_with(&[]);
    cache.set_len(DISK).unwrap();
    for (piece, content) in (0..).zip(complete.chunks(4096)) {
        if has_bit(input.ready, piece) {
            cache.write_all_at(content, piece * PAGE_SIZE).unwrap();
        }
    }
    let settings = ImageSettings {
        ahead: input
            .ahead
            .iter()
            .map(|piece| u64::from(*piece) % COUNT)
            .collect(),
        read_ahead: u64::from(input.read_ahead) % COUNT,
        parallel: NonZeroUsize::MIN.saturating_add(usize::from(input.parallel) % 3),
        ..ImageSettings::new(DISK, PAGE_SIZE)
    };
    Image::new(cache, settings, Arc::<Source>::clone(source)).unwrap()
}

/// Connects a VM to a server with the image.
fn connect(image: &Image, process: impl FnOnce(&mut Vm) -> Effect) {
    let serve = |socket| -> Result<(), ServerError> {
        let server = Server::new(|name: &str, _: &Cancellation| match name {
            IMAGE => Ok(image.clone()),
            _ => Err("unknown image".into()),
        });
        server.serve_connection(socket, &Cancellation::new()?)
    };
    super::connect(serve, |vm| Some(process(vm)));
}

/// Returns the division of the disk.
fn pieces() -> Pieces {
    Pieces::new(DISK, PAGE_SIZE).unwrap()
}

/// Performs the handshake, and returns the file with the image.
fn greet(vm: &mut Vm) -> File {
    vm.send(&packet_of(&KilnMessage::hello(IMAGE)), false);
    let (message, file) = vm.next().unwrap();
    check_welcome(&message, file)
}

/// Checks the answer to `hello`, and returns its file, which the VM can only read.
fn check_welcome(message: &ServerMessage, file: Option<File>) -> File {
    let welcome = ServerMessage::Welcome {
        version: VERSION,
        disk_bytes: DISK,
        piece_bytes: PAGE_SIZE,
    };
    assert_eq!(*message, welcome);
    let file = file.unwrap();
    assert!(file.write_at(&[0], 0).is_err(), "the image is writable");
    file
}

/// Requests all pieces until each one is ready.
fn load(vm: &mut Vm) {
    let pieces = pieces();
    let want = |vm: &mut Vm, part| vm.send(&packet_of(&KilnMessage::Want(part)), false);
    want(vm, pieces.part(&(0..COUNT)));
    let mut ready = BTreeSet::new();
    while ready.len() < usize::try_from(COUNT).unwrap() {
        match vm.next().unwrap() {
            (ServerMessage::Ready(part), None) => {
                for piece in pieces.numbers(part).unwrap() {
                    assert!(ready.insert(piece), "piece {piece} was reported twice");
                }
            }
            // The next fetch succeeds.
            (
                ServerMessage::Unavailable {
                    position,
                    size,
                    message,
                },
                None,
            ) => {
                assert!(!message.contains(char::is_control));
                want(vm, Part { position, size });
            }
            other => unreachable!("{other:?}"),
        }
    }
}

/// Performs the actions of an attacker on one connection. Returns the effect of the last one.
fn attack(vm: &mut Vm, connection: &Connection) -> Effect {
    let pieces = pieces();
    let hello = connection.hello.as_ref();
    let hello = hello.and_then(|action| action.packet(&pieces));
    let (packet, has_file) =
        hello.unwrap_or_else(|| (packet_of(&KilnMessage::hello(IMAGE)), false));
    let mut effect = effect_of_first(&packet);
    vm.send(&packet, has_file);
    let is_welcome = effect == Effect::Continues;
    for action in &connection.actions {
        if effect != Effect::Continues {
            break;
        }
        if let Some((packet, has_file)) = action.packet(&pieces) {
            effect = effect_of(&packet, &pieces);
            vm.send(&packet, has_file);
        } else {
            vm.receive();
        }
    }
    examine(vm, is_welcome, effect);
    effect
}

/// Returns the effect of the first packet.
fn effect_of_first(packet: &[u8]) -> Effect {
    match message_in(packet) {
        Ok(KilnMessage::Hello { versions, image })
            if versions.contains(&VERSION) && image == IMAGE =>
        {
            Effect::Continues
        }
        Ok(_) => Effect::Fails,
        Err(effect) => effect,
    }
}

/// Returns the effect of a later packet.
fn effect_of(packet: &[u8], pieces: &Pieces) -> Effect {
    match message_in(packet) {
        Ok(KilnMessage::Want(part)) if pieces.numbers(part).is_some() => Effect::Continues,
        Ok(_) => Effect::Fails,
        Err(effect) => effect,
    }
}

/// Checks the messages that the attacker has received. After a failure, they are complete.
fn examine(vm: &mut Vm, is_welcome: bool, effect: Effect) {
    if effect == Effect::Fails {
        while !vm.has_ended {
            vm.wait(rustix::event::PollFlags::IN);
            vm.receive();
        }
        let last = vm.inbox.pop_back();
        assert!(
            matches!(last, Some((ServerMessage::Failed(_), None))),
            "{last:?}"
        );
    }
    let Some((message, file)) = vm.inbox.pop_front() else {
        assert!(!is_welcome || effect != Effect::Fails);
        return;
    };
    assert!(is_welcome);
    let file = check_welcome(&message, file);
    let pieces = pieces();
    for message in vm.inbox.drain(..) {
        match message {
            (ServerMessage::Ready(part), None) => {
                for piece in pieces.numbers(part).unwrap() {
                    let Part { position, size } = pieces.part(&(piece..piece + 1));
                    let mut loaded = vec![0; usize::try_from(size).unwrap()];
                    file.read_exact_at(&mut loaded, position).unwrap();
                    assert_eq!(loaded, content([piece])[..loaded.len()]);
                }
            }
            (ServerMessage::Unavailable { position, size, .. }, None) => {
                assert!(pieces.numbers(Part { position, size }).is_some());
            }
            other => unreachable!("{other:?}"),
        }
    }
}
