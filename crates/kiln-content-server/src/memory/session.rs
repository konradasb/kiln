//! The conversation with one VM.
//!
//! One thread owns the state. The threads that fetch chunks send their results to it.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::os::fd::AsFd;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use kiln_memory_protocol::{
    FIRST_VERSION, Failure, KilnMessage, MemoryIdentity, PAGE_SIZE, Part, RECONNECTION_VERSION,
    ServerMessage, WINDOW,
};
use kiln_message_socket::displayable;

use super::chunk::{Content, file_in_memory};
use super::{AtEnd, Chunk, Memory, MemorySource, Server, Vm};
use crate::connection::{Connection, Event};
use crate::error::catch;
use crate::fetch_queue::FetchQueue;
use crate::fetch_threads::FetchThreads;
use crate::read_only::{is_writable, reopen_protected};
use crate::runs::Runs;
use crate::{Cancellation, ServerError, SourceError};

/// The connection to a VM.
pub(super) type VmConnection = Connection<ServerMessage, KilnMessage>;

/// The conversation after the handshake.
struct Session<'server> {
    /// The connection.
    connection: &'server mut VmConnection,
    /// The memory of the VM.
    memory: Memory,
    /// The threads that fetch chunks.
    threads: &'server FetchThreads,
    /// The end of the fetches.
    cancellation: &'server Cancellation,
    /// The chunks that the guest waits for, oldest first, with some that are already being fetched.
    wanted: Runs,
    /// Whether the guest has waited for each chunk.
    waited: Vec<bool>,
    /// The chunks to prefetch.
    queue: FetchQueue,
    /// The maximum number of concurrent fetches.
    parallel: usize,
    /// The maximum number of chunks that are being fetched or offered.
    window: usize,
    /// The sender for the results of the fetches.
    sender: Sender<Fetched>,
    /// The results of the fetches. There are at most `parallel`.
    fetched: Receiver<Fetched>,
    /// The number of fetches whose results were not processed.
    fetching: usize,
    /// The number of those that prefetch.
    ahead: usize,
    /// The files of the chunks that Kiln has not taken yet, by the ID of the offer. `None` is a
    /// file that only Kiln needs.
    offers: HashMap<u64, Option<Chunk>>,
    /// The ID of the last offer.
    last_id: u64,
}

/// The result of a fetch.
struct Fetched {
    /// The number of the chunk.
    chunk: u64,
    /// Whether the chunk was prefetched.
    is_ahead: bool,
    /// The content.
    content: Result<Chunk, SourceError>,
}

/// The content of `hello`.
struct Greeting {
    /// The VM.
    vm: Vm,
    /// The size of the window.
    window: usize,
    /// The versions of the protocol that Kiln offers.
    versions: Vec<u32>,
}

/// Provides a VM with its memory. Returns after the VM has received all of it. Sets `at_end` to the
/// behavior of the VM if the conversation ends early.
pub(super) fn serve<Open>(
    server: &Server<Open>,
    connection: &mut VmConnection,
    threads: &FetchThreads,
    cancellation: &Cancellation,
    at_end: &mut AtEnd,
) -> Result<(), ServerError>
where
    Open: Fn(&Vm, &Cancellation) -> Result<Memory, SourceError> + Send + Sync,
{
    let Greeting {
        vm,
        window,
        versions,
    } = greeting(connection.first()?)?;
    if !versions.contains(&RECONNECTION_VERSION) {
        *at_end = AtEnd::VmFails;
    }
    let open = || (server.open)(&vm, cancellation);
    let memory = connection.run_while_open(cancellation, open)?;
    if memory.size != vm.memory_bytes {
        return Err(ServerError::MemorySize {
            memory: memory.size,
            vm: vm.memory_bytes,
        });
    }
    let welcome = welcome(&versions, &memory)?;
    if matches!(welcome, ServerMessage::Welcome { memory: None, .. }) {
        *at_end = AtEnd::VmFails;
    }
    connection.send(&welcome, None)?;
    // `Memory` limits the number of chunks, so it fits.
    let count = usize::try_from(memory.count()).unwrap_or_default();
    let (sender, fetched) = channel();
    let session = Session {
        connection,
        memory,
        threads,
        cancellation,
        wanted: Runs::default(),
        waited: vec![false; count],
        queue: FetchQueue::new(count),
        parallel: server.parallel.get(),
        window,
        sender,
        fetched,
        fetching: 0,
        ahead: 0,
        offers: HashMap::new(),
        last_id: 0,
    };
    session.run()
}

/// Checks the first message.
fn greeting(message: KilnMessage) -> Result<Greeting, ServerError> {
    let (versions, snapshot, memory_bytes, window) = match message {
        KilnMessage::Hello {
            versions,
            snapshot,
            memory_bytes,
            window,
            ..
        } => (versions, snapshot, memory_bytes, window),
        KilnMessage::Failed(failure) => return Err(failed(&failure)),
        _ => return Err(ServerError::NotHello),
    };
    if ![FIRST_VERSION, RECONNECTION_VERSION]
        .iter()
        .any(|version| versions.contains(version))
    {
        return Err(ServerError::Version(RECONNECTION_VERSION));
    }
    if memory_bytes == 0 || !memory_bytes.is_multiple_of(PAGE_SIZE) {
        return Err(ServerError::VmMemory(memory_bytes));
    }
    // A larger window would allow the VM to keep more files of the server open.
    let window = NonZeroUsize::new(window).ok_or(ServerError::NoWindow)?;
    let vm = Vm {
        snapshot,
        memory_bytes,
    };
    Ok(Greeting {
        vm,
        window: window.get().min(WINDOW),
        versions,
    })
}

/// Selects the newest possible version of the protocol. The version with reconnections requires an
/// identity.
fn welcome(versions: &[u32], memory: &Memory) -> Result<ServerMessage, ServerError> {
    let identity = memory.identity.clone();
    let identity = identity.filter(|_| versions.contains(&RECONNECTION_VERSION));
    if let Some(identity) = identity {
        return Ok(ServerMessage::Welcome {
            version: RECONNECTION_VERSION,
            memory: Some(MemoryIdentity {
                memory_bytes: memory.size,
                identity,
            }),
        });
    }
    if !versions.contains(&FIRST_VERSION) {
        return Err(ServerError::NoIdentity);
    }
    Ok(ServerMessage::Welcome {
        version: FIRST_VERSION,
        memory: None,
    })
}

/// Returns the error for a failure of Kiln.
fn failed(failure: &Failure) -> ServerError {
    ServerError::Kiln(displayable(&failure.message))
}

impl Session<'_> {
    /// Processes messages and fetched chunks until the VM has all of its memory.
    fn run(mut self) -> Result<(), ServerError> {
        self.announce_zeros()?;
        for chunk in &self.memory.ahead {
            self.queue.expect(*chunk);
        }
        loop {
            self.fetch()?;
            match self.connection.next()? {
                Event::Signal => {
                    while let Ok(fetched) = self.fetched.try_recv() {
                        self.offer(fetched)?;
                    }
                }
                Event::Message(KilnMessage::Complete {}) => return Ok(()),
                Event::Message(message) => self.answer(message)?,
            }
        }
    }

    /// Reports all chunks that are known to contain only zeros, as few long ranges.
    fn announce_zeros(&mut self) -> Result<(), ServerError> {
        let mut zeros = 0..0;
        for chunk in 0..self.memory.count() {
            if self.call(chunk, |source| source.is_zero(chunk))? {
                self.queue.skip(chunk);
                if zeros.is_empty() {
                    zeros.start = chunk;
                }
                zeros.end = chunk.saturating_add(1);
            } else if !zeros.is_empty() {
                let part = self.memory.part(&zeros);
                self.connection.send(&ServerMessage::Zeros(part), None)?;
                zeros = 0..0;
            }
        }
        if !zeros.is_empty() {
            let part = self.memory.part(&zeros);
            self.connection.send(&ServerMessage::Zeros(part), None)?;
        }
        Ok(())
    }

    /// Processes a message.
    fn answer(&mut self, message: KilnMessage) -> Result<(), ServerError> {
        match message {
            KilnMessage::Want(part) => {
                for chunk in self.memory.chunks(part)? {
                    self.want(chunk)?;
                }
            }
            KilnMessage::Soon { ranges } => self.expect(&ranges)?,
            KilnMessage::Present { ranges } => self.skip(&ranges)?,
            KilnMessage::Taken { id } => {
                // This drops the file.
                self.offers
                    .remove(&id)
                    .ok_or(ServerError::UnknownOffer(id))?;
            }
            KilnMessage::Failed(failure) => return Err(failed(&failure)),
            KilnMessage::Hello { .. } => return Err(ServerError::SecondHello),
            // The caller has processed this message.
            KilnMessage::Complete {} => {}
        }
        Ok(())
    }

    /// Requests a chunk that the guest waits for.
    fn want(&mut self, chunk: u64) -> Result<(), ServerError> {
        let index = usize::try_from(chunk).ok();
        let waited = index.and_then(|index| self.waited.get_mut(index));
        // Each chunk is fetched once, so a later request changes nothing.
        if let Some(waited @ false) = waited {
            *waited = true;
            self.call(chunk, |source| source.waited(chunk))?;
            self.wanted.push(chunk);
        }
        Ok(())
    }

    /// Calls a function of the source for a chunk. A panic is an error, which the VM reports.
    /// Otherwise, the VM would connect again, and the panic could occur again.
    fn call<T>(
        &self,
        chunk: u64,
        function: impl FnOnce(&dyn MemorySource) -> T,
    ) -> Result<T, ServerError> {
        let result = catch(|| Ok(function(&*self.memory.source)));
        result.map_err(|source| ServerError::Fetch { chunk, source })
    }

    /// Gives the chunks in these ranges priority over earlier ones to prefetch.
    fn expect(&mut self, ranges: &[Part]) -> Result<(), ServerError> {
        let chunks = ranges.iter().map(|range| self.memory.chunks(*range));
        let chunks: Vec<_> = chunks.collect::<Result<_, _>>()?;
        // Two ranges can share a chunk, but do not overlap. The limit ends the work for a message
        // with many long ranges.
        let limit = self.waited.len().saturating_add(ranges.len());
        self.queue.prefer(chunks.into_iter().flatten().take(limit));
        Ok(())
    }

    /// Skips the chunks that the guest already has completely.
    fn skip(&mut self, ranges: &[Part]) -> Result<(), ServerError> {
        let chunks = ranges.iter().map(|range| self.memory.chunks_within(*range));
        let chunks: Vec<_> = chunks.collect::<Result<_, _>>()?;
        // The ranges do not overlap. The limit ends the work for a message in which they do.
        for chunk in chunks.into_iter().flatten().take(self.waited.len()) {
            self.queue.skip(chunk);
        }
        Ok(())
    }

    /// Starts as many fetches as the limits allow. At most half of them prefetch, so that urgent
    /// requests do not have to wait.
    fn fetch(&mut self) -> Result<(), ServerError> {
        loop {
            let used = self.fetching.saturating_add(self.offers.len());
            if self.fetching >= self.parallel || used >= self.window {
                return Ok(());
            }
            let has_room_ahead =
                self.ahead < self.parallel.div_ceil(2) && used < self.window.div_ceil(2);
            let (chunk, is_ahead) =
                if let Some(chunk) = self.queue.next_wanted(|| self.wanted.pop()) {
                    (chunk, false)
                } else if has_room_ahead && let Some(chunk) = self.queue.next_expected() {
                    (chunk, true)
                } else {
                    return Ok(());
                };
            let source = Arc::clone(&self.memory.source);
            let cancellation = self.cancellation.clone();
            let (sender, signal) = (self.sender.clone(), self.connection.signal());
            self.threads.run(Box::new(move || {
                let content = catch(|| source.fetch(chunk, &cancellation));
                // This fails if the conversation has ended.
                let _ = sender.send(Fetched {
                    chunk,
                    is_ahead,
                    content,
                });
                signal.raise();
            }))?;
            self.fetching = self.fetching.saturating_add(1);
            self.ahead = self.ahead.saturating_add(usize::from(is_ahead));
        }
    }

    /// Offers a fetched chunk to Kiln.
    fn offer(&mut self, fetched: Fetched) -> Result<(), ServerError> {
        let Fetched {
            chunk,
            is_ahead,
            content,
        } = fetched;
        self.fetching = self.fetching.saturating_sub(1);
        self.ahead = self.ahead.saturating_sub(usize::from(is_ahead));
        let content = content.map_err(|source| ServerError::Fetch { chunk, source })?;
        let part = self.memory.part(&(chunk..chunk.saturating_add(1)));
        let id = self.last_id.wrapping_add(1);
        let provide = |offset| ServerMessage::Provide {
            id,
            position: part.position,
            size: part.size,
            offset,
        };
        let kept = match content.0 {
            // Kiln does not acknowledge zeros.
            Content::Zeros => return self.connection.send(&ServerMessage::Zeros(part), None),
            Content::File(ref file, offset) => {
                let file = (**file).as_fd();
                let for_reading = is_writable(file)
                    .and_then(|is_writable| is_writable.then(|| reopen_protected(file)).transpose())
                    .map_err(ServerError::Reopen)?;
                let file = for_reading.as_ref().map_or(file, AsFd::as_fd);
                self.connection.send(&provide(offset), Some(file))?;
                Some(content)
            }
            Content::Bytes(bytes) => {
                let size = usize::try_from(part.size).ok();
                let bytes =
                    size.and_then(|size| bytes.get(..size))
                        .ok_or(ServerError::ShortChunk {
                            chunk,
                            actual: bytes.len(),
                            expected: part.size,
                        })?;
                let file = file_in_memory(bytes)?;
                self.connection.send(&provide(0), Some(file.as_fd()))?;
                // The memory is freed when Kiln closes its own descriptor.
                None
            }
        };
        self.offers.insert(id, kept);
        self.last_id = id;
        Ok(())
    }
}
