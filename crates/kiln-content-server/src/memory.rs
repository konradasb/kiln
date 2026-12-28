//! Memory servers, which supply the memory of restored VMs.
//!
//! A VM can be restored before its memory is on the host. The caller provides a [`MemorySource`],
//! which fetches one chunk of the memory:
//!
//! ```no_run
//! use std::fs::File;
//! use std::path::{Path, PathBuf};
//! use std::sync::Arc;
//!
//! use kiln_content_server::memory::{Chunk, Memory, MemorySource, Server, Vm};
//! use kiln_content_server::{Cancellation, Listener, SourceError};
//!
//! /// Chunks of this size let the guest use huge pages.
//! const CHUNK_SIZE: u64 = 2 << 20;
//!
//! /// The memory of a snapshot, in a directory that the hosts share.
//! struct SharedFile(Arc<File>);
//!
//! impl MemorySource for SharedFile {
//!     fn fetch(&self, chunk: u64, _: &Cancellation) -> Result<Chunk, SourceError> {
//!         Ok(Chunk::file(Arc::clone(&self.0), chunk * CHUNK_SIZE))
//!     }
//! }
//!
//! /// Finds the memory of a VM.
//! fn open(vm: &Vm, _: &Cancellation) -> Result<Memory, SourceError> {
//!     let name = Path::new(&vm.snapshot).file_name().ok_or("the snapshot has no ID")?;
//!     let directory = PathBuf::from("/shared").join(name);
//!     let file = File::open(directory.join("memory"))?;
//!     let size = file.metadata()?.len();
//!     Ok(Memory::new(size, CHUNK_SIZE, Arc::new(SharedFile(Arc::new(file))))?)
//! }
//!
//! # fn main() -> Result<(), SourceError> {
//! let stop = Cancellation::new()?;
//! // Another thread can call `stop.cancel()`.
//! Server::new(open).serve(Listener::new("/run/memory.sock")?, &stop)?;
//! # Ok(())
//! # }
//! ```
//!
//! `kiln snapshot restore --memory-server /run/memory.sock` then restores a VM.
//!
//! Chunks that a vCPU waits for have priority. The others are prefetched in the order that Kiln and
//! [`Memory::with_ahead`] specify.
//!
//! If a chunk cannot be fetched, the VM is terminated, because a guest cannot continue with a part
//! of its memory missing. [`MemorySource::fetch`] should therefore retry as long as success is
//! possible.

mod chunk;
mod session;
#[cfg(test)]
mod tests;

use std::fmt::{self, Debug, Formatter};
use std::io;
use std::num::{NonZeroU64, NonZeroUsize};
use std::ops::Range;
use std::os::fd::OwnedFd;
use std::sync::Arc;

use kiln_memory_protocol::{Failure, PAGE_SIZE, Part, ServerMessage};
use kiln_message_socket::MessageError;
use thiserror::Error;

pub use chunk::Chunk;

use crate::cancellation::CancelOnDrop;
use crate::connection::{Connection, failure_text};
use crate::fetch_threads::FetchThreads;
use crate::{Cancellation, DEFAULT_PARALLEL, Listener, ServerError, SourceError};

/// The default number of connections for each process. A VM has one connection, but one program can
/// open the connections of many VMs, and pass them to Kiln.
const DEFAULT_CONNECTIONS: NonZeroUsize = NonZeroUsize::new(256).unwrap();

/// The maximum number of chunks. The server keeps the state of each chunk.
const MAX_CHUNKS: u64 = 1 << 26;

/// A VM that requests its memory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Vm {
    /// The ID of the snapshot, which is in the first line of its file `state`. It comes from the
    /// client, so check it before using it in a path.
    pub snapshot: String,
    /// The memory size of the guest, in bytes.
    pub memory_bytes: u64,
}

/// The content of the memory of a VM, which corresponds to the file `memory` of a full snapshot. It
/// consists of numbered chunks, starting with 0.
pub trait MemorySource: Send + Sync {
    /// Returns the content of a chunk. This is called once for each chunk, from several threads
    /// concurrently. `cancellation` happens when the chunk is no longer needed.
    ///
    /// # Errors
    ///
    /// An error terminates the VM, which reports it.
    fn fetch(&self, chunk: u64, cancellation: &Cancellation) -> Result<Chunk, SourceError>;

    /// Returns whether a chunk is known to contain only zeros, so that it does not need to be
    /// fetched. Such chunks use no memory until the guest writes to them.
    fn is_zero(&self, chunk: u64) -> bool {
        let _ = chunk;
        false
    }

    /// Reports that the guest waits for a chunk. This is called at most once for each chunk, not
    /// for those that were prefetched in time, and never concurrently for one VM. It must return
    /// immediately.
    ///
    /// The best value of [`Memory::with_ahead`] for the next restore of the same snapshot consists
    /// of the previous value, followed by these chunks.
    fn waited(&self, chunk: u64) {
        let _ = chunk;
    }
}

/// The memory of one VM.
#[derive(Clone)]
pub struct Memory {
    /// The size, in bytes. It is not zero.
    size: u64,
    /// The size of each chunk except the last, in bytes.
    chunk_size: NonZeroU64,
    /// The chunks to prefetch, in descending order of priority.
    ahead: Vec<u64>,
    /// The content.
    source: Arc<dyn MemorySource>,
}

/// The parameters of a memory are invalid.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum InvalidMemory {
    /// The size of the memory is not a positive multiple of the page size.
    #[error("the memory size of {0} bytes is not a positive multiple of 4096")]
    Size(u64),
    /// The size of a chunk is not a positive multiple of the page size.
    #[error("the chunk size of {0} bytes is not a positive multiple of 4096")]
    ChunkSize(u64),
    /// The memory has too many chunks.
    #[error("the memory has {0} chunks instead of at most 67108864")]
    Count(u64),
    /// A chunk to prefetch does not exist.
    #[error("chunk {chunk} cannot be prefetched, because the memory has {count} chunks")]
    Ahead {
        /// The number of the chunk.
        chunk: u64,
        /// The number of chunks.
        count: u64,
    },
}

impl Memory {
    /// Describes a memory of this size. All chunks have the same size, except that the last one can
    /// be shorter. A chunk size that is a multiple of 2 MiB allows huge pages, which make the guest
    /// faster. Both sizes are in bytes.
    ///
    /// # Errors
    ///
    /// Fails if a size is not a positive multiple of 4096, or if there are more than 67,108,864
    /// chunks.
    pub fn new(
        size: u64,
        chunk_size: u64,
        source: Arc<dyn MemorySource>,
    ) -> Result<Self, InvalidMemory> {
        if size == 0 || !size.is_multiple_of(PAGE_SIZE) {
            return Err(InvalidMemory::Size(size));
        }
        let chunk_size = NonZeroU64::new(chunk_size)
            .filter(|chunk_size| chunk_size.get().is_multiple_of(PAGE_SIZE))
            .ok_or(InvalidMemory::ChunkSize(chunk_size))?;
        let memory = Self {
            size,
            chunk_size,
            ahead: Vec::new(),
            source,
        };
        let count = memory.count();
        if count > MAX_CHUNKS {
            return Err(InvalidMemory::Count(count));
        }
        Ok(memory)
    }

    /// Prefetches these chunks, in descending order of priority, after those that Kiln specifies.
    ///
    /// # Errors
    ///
    /// Fails if one of the chunks does not exist.
    pub fn with_ahead(mut self, chunks: Vec<u64>) -> Result<Self, InvalidMemory> {
        let count = self.count();
        if let Some(chunk) = chunks.iter().copied().find(|chunk| *chunk >= count) {
            return Err(InvalidMemory::Ahead { chunk, count });
        }
        self.ahead = chunks;
        Ok(self)
    }

    /// Returns the number of chunks.
    fn count(&self) -> u64 {
        self.size.div_ceil(self.chunk_size.get())
    }

    /// Returns the range of these chunks for a message.
    fn part(&self, chunks: &Range<u64>) -> Part {
        let position = |chunk: u64| chunk.saturating_mul(self.chunk_size.get()).min(self.size);
        Part::from(position(chunks.start)..position(chunks.end))
    }

    /// Returns the chunks that overlap the range of a message.
    fn chunks(&self, part: Part) -> Result<Range<u64>, ServerError> {
        let positions = part.positions(self.size).ok_or(part)?;
        Ok(positions.start / self.chunk_size..positions.end.div_ceil(self.chunk_size.get()))
    }
}

impl Debug for Memory {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let mut fields = formatter.debug_struct("Memory");
        fields.field("size", &self.size);
        fields.field("chunk_size", &self.chunk_size);
        fields.finish_non_exhaustive()
    }
}

/// A memory server.
#[derive(Clone, Debug)]
pub struct Server<Open> {
    /// Returns the memory of a VM.
    open: Open,
    /// The number of concurrent fetches for each VM.
    parallel: NonZeroUsize,
    /// The number of connections for each process.
    connections: NonZeroUsize,
}

impl<Open> Server<Open>
where
    Open: Fn(&Vm, &Cancellation) -> Result<Memory, SourceError> + Send + Sync,
{
    /// Creates a server that calls `open` for the memory of each VM. An error terminates the VM,
    /// which reports it. The cancellation happens when the VM or the server ends.
    pub fn new(open: Open) -> Self {
        Self {
            open,
            parallel: DEFAULT_PARALLEL,
            connections: DEFAULT_CONNECTIONS,
        }
    }

    /// Changes the maximum number of concurrent fetches for each VM, which is 16 by default. At
    /// most half of them prefetch, rounded up.
    #[must_use]
    pub fn with_parallel(mut self, fetches: NonZeroUsize) -> Self {
        self.parallel = fetches;
        self
    }

    /// Changes the maximum number of concurrent connections for each process, which is 256 by
    /// default. [`Self::serve`] refuses further ones, so that one VM process cannot use up the open
    /// files of the server. A VM has one connection. If your program opens the connections of more
    /// VMs, and passes them to Kiln, increase this number.
    #[must_use]
    pub fn with_connections_per_process(mut self, connections: NonZeroUsize) -> Self {
        self.connections = connections;
        self
    }

    /// Provides all connecting VMs with their memory until `stop`. Then removes the socket, and
    /// returns after all connections have ended. VMs that have not received all of their memory by
    /// then are terminated.
    ///
    /// The errors of single VMs go to the log.
    ///
    /// # Errors
    ///
    /// Fails if the socket cannot accept connections. The connections end in this case too.
    pub fn serve(&self, listener: Listener, stop: &Cancellation) -> io::Result<()> {
        let serve = |connection, stop: &_| self.serve_connection(connection, stop);
        listener.serve_all(stop, self.connections, "provide the memory of a VM", serve)
    }

    /// Provides the VM at the other end of a connection with its memory. Returns after the VM has
    /// received all of its memory or has ended, and no fetch is running.
    ///
    /// # Errors
    ///
    /// Fails if the VM did not receive all of its memory, although it has not ended.
    pub fn serve_connection(
        &self,
        connection: OwnedFd,
        stop: &Cancellation,
    ) -> Result<(), ServerError> {
        let mut connection = Connection::new(connection, stop)?;
        let cancellation = CancelOnDrop(stop.child()?);
        let threads = FetchThreads::new(self.parallel);
        let result = session::serve(self, &mut connection, &threads, &cancellation.0);
        let result = match result {
            Err(ServerError::Connection(MessageError::Closed)) => Ok(()),
            result => result,
        };
        drop(cancellation);
        if let Err(error) = &result {
            connection.finish(ServerMessage::Failed(Failure {
                message: failure_text(error),
            }));
        } else {
            drop(connection);
        }
        threads.finish();
        result
    }
}
