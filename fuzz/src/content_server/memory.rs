//! A VM that loads its memory.

mod progress;

use std::collections::BTreeSet;
use std::fs::File;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use arbitrary::Arbitrary;
use kiln_content_server::memory::{Chunk, Memory, MemorySource, Server, Vm as RestoredVm};
use kiln_content_server::{Cancellation, ServerError, SourceError};
use kiln_memory_protocol::{
    Failure, KilnMessage, PIECE_SIZE, Part, ServerMessage, VERSIONS, WINDOW,
};
use progress::Progress;
use rustix::event::PollFlags;

use super::{Effect, PAGE_SIZE, content, file_with, has_bit, message_in, packet_of};

/// The number of pages.
const PAGES: u64 = 14;

/// The size of the memory in bytes.
const SIZE: u64 = PAGES * PAGE_SIZE;

/// The ID of the only snapshot.
const SNAPSHOT: &str = "fuzz";

/// An ID that no offer has.
const UNKNOWN_ID: u64 = 1000;

/// The process of a VM.
type Vm = super::Vm<ServerMessage>;

/// The memory and the actions of its VM.
#[derive(Arbitrary, Debug)]
pub(super) struct Input {
    /// The parameters of the memory.
    memory: Parameters,
    /// The window in the first message.
    window: u8,
    /// Whether the VM supports the second version of the protocol.
    is_second: bool,
    /// The first message, if it is another one.
    hello: Option<Hello>,
    /// The later actions.
    actions: Vec<Action>,
}

/// The parameters of the memory.
#[derive(Arbitrary, Clone, Debug)]
struct Parameters {
    /// The number of pages in each chunk, minus one.
    chunk_pages: u8,
    /// The chunks that are known to contain zeros, as bits.
    zeros: u16,
    /// The chunks that turn out to contain zeros.
    late_zeros: u16,
    /// The chunks that the server offers in a file of its own.
    in_file: u16,
    /// The only chunk that cannot be fetched.
    failing: Option<u8>,
    /// The chunks to prefetch.
    ahead: Vec<u8>,
    /// Whether the memory has an identity.
    has_identity: bool,
    /// The number of concurrent fetches, minus one.
    parallel: u8,
}

/// An unusual first message of a VM.
#[derive(Arbitrary, Debug)]
enum Hello {
    /// A message with arbitrary values.
    Values(Vec<u32>, Option<u64>, usize),
    /// Another message.
    Other(Action),
}

/// An action of the VM.
#[derive(Arbitrary, Debug)]
enum Action {
    /// Requests a range of pages.
    Want(Pages),
    /// Announces requests.
    Soon(Vec<Pages>),
    /// Reports pages that the VM already has.
    Present(Vec<Pages>),
    /// Receives all messages that have arrived, and accepts this number of offers.
    Take(u8),
    /// Accepts an offer that does not exist.
    TakeUnknown(u8),
    /// Sends one of the messages with a range, with arbitrary numbers.
    Numbers(u8, u64, u64),
    /// Reports that the memory is complete.
    Complete,
    /// Reports a failure.
    Fail(String),
    /// Sends `hello` again.
    Hello,
    /// Sends arbitrary bytes, optionally with a file.
    Send(Vec<u8>, bool),
}

/// A range of pages.
#[derive(Arbitrary, Clone, Copy, Debug)]
struct Pages(u8, u8);

impl From<Pages> for Part {
    fn from(Pages(first, count): Pages) -> Self {
        let first = u64::from(first) % PAGES;
        let count = u64::from(count) % (PAGES - first) + 1;
        Self::from(first * PAGE_SIZE..(first + count) * PAGE_SIZE)
    }
}

impl Input {
    /// Returns the first packet, and whether a file is sent with it.
    fn hello(&self) -> (Vec<u8>, bool) {
        let message = match self.hello {
            None => {
                let count = if self.is_second { 2 } else { 1 };
                let window = usize::from(self.window) % 16 + 1;
                hello(&VERSIONS[..count], SIZE, window)
            }
            Some(Hello::Values(ref versions, size, window)) => {
                hello(versions, size.unwrap_or(SIZE), window)
            }
            Some(Hello::Other(ref action)) => return action.packet().unwrap_or_default(),
        };
        (packet_of(&message), false)
    }
}

/// Returns the first message of a VM.
fn hello(versions: &[u32], memory_bytes: u64, window: usize) -> KilnMessage {
    KilnMessage::Hello {
        versions: versions.to_vec(),
        snapshot: SNAPSHOT.to_owned(),
        memory_bytes,
        page_bytes: PAGE_SIZE,
        piece_bytes: PIECE_SIZE,
        window,
    }
}

impl Action {
    /// Returns the packet, and whether a file is sent with it. The acceptance of offers has none.
    fn packet(&self) -> Option<(Vec<u8>, bool)> {
        let parts = |ranges: &[Pages]| ranges.iter().copied().map(Part::from).collect();
        let message = match *self {
            Self::Want(pages) => KilnMessage::Want(pages.into()),
            Self::Soon(ref ranges) => KilnMessage::Soon {
                ranges: parts(ranges),
            },
            Self::Present(ref ranges) => KilnMessage::Present {
                ranges: parts(ranges),
            },
            Self::Take(_) => return None,
            Self::TakeUnknown(id) => KilnMessage::Taken {
                id: UNKNOWN_ID + u64::from(id),
            },
            Self::Numbers(kind, position, size) => {
                let part = Part { position, size };
                match kind % 3 {
                    0 => KilnMessage::Want(part),
                    1 => KilnMessage::Soon { ranges: vec![part] },
                    _ => KilnMessage::Present { ranges: vec![part] },
                }
            }
            Self::Complete => KilnMessage::Complete {},
            Self::Fail(ref message) => KilnMessage::Failed(Failure {
                message: message.clone(),
            }),
            Self::Hello => hello(&VERSIONS, SIZE, WINDOW),
            Self::Send(ref packet, has_file) => {
                // The ID could be that of an offer that the VM has not received yet.
                let is_taken = matches!(message_in(packet), Ok(KilnMessage::Taken { .. }));
                return (!is_taken).then(|| (packet.clone(), has_file));
            }
        };
        Some((packet_of(&message), false))
    }
}

impl Parameters {
    /// Returns the number of pages in each chunk except the last.
    fn chunk_pages(&self) -> u64 {
        u64::from(self.chunk_pages) % 5 + 1
    }

    /// Returns the number of chunks.
    fn count(&self) -> u64 {
        PAGES.div_ceil(self.chunk_pages())
    }

    /// Returns the numbers of the pages in a chunk.
    fn pages(&self, chunk: u64) -> Range<u64> {
        let start = chunk * self.chunk_pages();
        start..(start + self.chunk_pages()).min(PAGES)
    }

    /// Returns whether a chunk contains zeros.
    fn is_zero(&self, chunk: u64) -> bool {
        has_bit(self.zeros | self.late_zeros, chunk)
    }

    /// Returns the chunk that cannot be fetched.
    fn failing(&self) -> Option<u64> {
        self.failing.map(|chunk| u64::from(chunk) % self.count())
    }

    /// Describes the memory to the server.
    fn memory(&self, source: Arc<Source>) -> Memory {
        let chunk_size = self.chunk_pages() * PAGE_SIZE;
        let memory = Memory::new(SIZE, chunk_size, source).unwrap();
        let ahead = self
            .ahead
            .iter()
            .map(|chunk| u64::from(*chunk) % self.count());
        let memory = memory.with_ahead(ahead.collect()).unwrap();
        if self.has_identity {
            memory.with_identity(SNAPSHOT).unwrap()
        } else {
            memory
        }
    }
}

/// The content of the memory.
struct Source {
    /// The parameters.
    parameters: Parameters,
    /// A file with the whole memory.
    file: Arc<File>,
    /// The fetched chunks.
    fetched: Mutex<Vec<u64>>,
    /// The chunks that the guest has waited for.
    waited: Mutex<Vec<u64>>,
}

impl MemorySource for Source {
    fn fetch(&self, chunk: u64, _: &Cancellation) -> Result<Chunk, SourceError> {
        // The server handles a panic in this function, so the list is checked later.
        self.fetched.lock().unwrap().push(chunk);
        let pages = self.parameters.pages(chunk);
        if self.parameters.failing() == Some(chunk) {
            Err("unavailable\n".into())
        } else if self.parameters.is_zero(chunk) {
            Ok(Chunk::zeros())
        } else if has_bit(self.parameters.in_file, chunk) {
            let offset = pages.start * PAGE_SIZE;
            Ok(Chunk::file(Arc::clone(&self.file), offset))
        } else {
            Ok(Chunk::bytes(content(pages)))
        }
    }

    fn is_zero(&self, chunk: u64) -> bool {
        has_bit(self.parameters.zeros, chunk)
    }

    fn waited(&self, chunk: u64) {
        self.waited.lock().unwrap().push(chunk);
    }
}

/// Runs the actions of a VM. The server fetches each chunk once, offers at most the window, and
/// provides the correct content of every chunk that the VM lacks.
pub(super) fn run(input: &Input) {
    let parameters = &input.memory;
    let source = Arc::new(Source {
        parameters: parameters.clone(),
        file: Arc::new(file_with(&content(0..PAGES))),
        fetched: Mutex::default(),
        waited: Mutex::default(),
    });
    let memory = parameters.memory(Arc::clone(&source));
    let serve = |socket| -> Result<(), ServerError> {
        let server = Server::new(|vm: &RestoredVm, _: &Cancellation| {
            if vm.snapshot == SNAPSHOT {
                Ok(memory.clone())
            } else {
                Err("unknown snapshot".into())
            }
        });
        let fetches = usize::from(parameters.parallel) % 4;
        let server = server.with_parallel(NonZeroUsize::MIN.saturating_add(fetches));
        server.serve_connection(socket, &Cancellation::new()?)
    };
    super::connect(serve, |vm| {
        let effect = act(vm, input);
        // Without the failing chunk, the result depends on the order of the threads.
        (effect == Effect::Fails || parameters.failing().is_none()).then_some(effect)
    });
    for chunks in [&source.fetched, &source.waited] {
        let chunks = chunks.lock().unwrap();
        let unique: BTreeSet<_> = chunks.iter().copied().collect();
        assert_eq!(unique.len(), chunks.len(), "{chunks:?}");
        assert!(unique.iter().all(|chunk| *chunk < parameters.count()));
    }
    let mut fetched = source.fetched.lock().unwrap().clone();
    fetched.retain(|chunk| has_bit(parameters.zeros, *chunk));
    assert!(
        fetched.is_empty(),
        "chunks of zeros were fetched: {fetched:?}"
    );
}

/// Performs the actions of a VM. If they are valid, the VM then loads the rest of its memory.
/// Returns the effect of the last message.
fn act(vm: &mut Vm, input: &Input) -> Effect {
    let (packet, has_file) = input.hello();
    let (mut progress, mut effect) = Progress::new(&input.memory, &packet);
    vm.send(&packet, has_file);
    for action in &input.actions {
        if effect != Effect::Continues {
            break;
        }
        if let Some((packet, has_file)) = action.packet() {
            effect = progress.effect_of(&packet);
            vm.send(&packet, has_file);
        } else if let Action::Take(count) = *action {
            vm.receive();
            progress.examine(vm);
            progress.take(vm, count.into());
        }
    }
    match effect {
        Effect::Continues => {
            progress.load(vm);
            vm.send(&packet_of(&KilnMessage::Complete {}), false);
            return Effect::Ends;
        }
        Effect::Ends => {}
        Effect::Fails => {
            while !vm.has_ended {
                vm.wait(PollFlags::IN);
                vm.receive();
            }
            progress.examine(vm);
            assert!(progress.has_failed);
        }
    }
    effect
}
