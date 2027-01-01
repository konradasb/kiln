//! The errors of a connection to a VM.

use std::error::Error;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};

use kiln_disk_protocol::Part as DiskPart;
use kiln_memory_protocol::Part as MemoryPart;
use kiln_message_socket::{MessageError, NotAConnection};
use thiserror::Error;

/// An error of the function that fetches the content.
pub type SourceError = Box<dyn Error + Send + Sync>;

/// The reason why a server has ended the connection to a VM.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ServerError {
    /// The connection failed, or Kiln sent an invalid message.
    #[error(transparent)]
    Connection(#[from] MessageError),
    /// The file descriptor is not a connection to Kiln.
    #[error(transparent)]
    NotAConnection(#[from] NotAConnection),
    /// The host refused a system call.
    #[error("a system call failed: {0}")]
    System(#[from] io::Error),
    /// The server was cancelled.
    #[error("the server is stopping")]
    Stopped,
    /// Kiln did not begin the conversation in time.
    #[error("the VM did not send `hello` in time")]
    NoHello,
    /// Kiln began the conversation with another message.
    #[error("the first message is not `hello`")]
    NotHello,
    /// Kiln sent `hello` again.
    #[error("unexpected second `hello`")]
    SecondHello,
    /// Kiln and this library have no protocol version in common.
    #[error("the VM does not support version {0} of the protocol")]
    Version(u32),
    /// The VM has lost another server, and cannot check whether this one has the same memory.
    #[error("the VM has connected again, but its memory has no identity")]
    NoIdentity,
    /// Kiln could not continue.
    #[error("Kiln failed: {0}")]
    Kiln(String),
    /// Kiln requested a range that is not part of the memory or the disk, or that the protocol does
    /// not allow.
    #[error("the range of {size} bytes at {position} is invalid")]
    Range {
        /// The start of the range, in bytes.
        position: u64,
        /// The size of the range, in bytes.
        size: u64,
    },
    /// The VM has a memory size that the protocol does not allow.
    #[error("the VM has an invalid memory size of {0} bytes")]
    VmMemory(u64),
    /// The VM accepts no offers.
    #[error("the VM accepts no `provide` messages")]
    NoWindow,
    /// Kiln acknowledged an offer that was not made, or was acknowledged before.
    #[error("the VM took the unknown offer {0}")]
    UnknownOffer(u64),
    /// The function that opens the memory or the image failed.
    #[error("{0}")]
    Open(SourceError),
    /// The memory has a different size than that of the VM.
    #[error("the memory has a size of {memory} bytes, but the VM has {vm} bytes")]
    MemorySize {
        /// The size of the memory, in bytes.
        memory: u64,
        /// The size that the VM expects, in bytes.
        vm: u64,
    },
    /// The file for the VM cannot be opened again for reading.
    #[error("cannot open the file for the VM: {0}")]
    Reopen(io::Error),
    /// The host has lost writes to the cache file, so a guest could read zeros or old data.
    #[error(
        "the host has lost writes to the cache file: stop all VMs that use the file, and remove it"
    )]
    CacheLost,
    /// A chunk of the memory could not be fetched.
    #[error("chunk {chunk}: {source}")]
    Fetch {
        /// The number of the chunk.
        chunk: u64,
        /// The cause.
        source: SourceError,
    },
    /// The content of a chunk is too short.
    #[error("chunk {chunk} has {actual} bytes instead of {expected}")]
    ShortChunk {
        /// The number of the chunk.
        chunk: u64,
        /// The size of the content, in bytes.
        actual: usize,
        /// The size of the chunk, in bytes.
        expected: u64,
    },
}

/// A function of the caller panicked.
#[derive(Debug, Error)]
#[error("a function of the server panicked")]
pub(crate) struct Panicked;

/// Calls a function of the caller, and converts a panic into an error. Otherwise, a VM could wait
/// forever for the result.
pub(crate) fn catch<T>(
    function: impl FnOnce() -> Result<T, SourceError>,
) -> Result<T, SourceError> {
    catch_unwind(AssertUnwindSafe(function)).unwrap_or_else(|_| Err(Panicked.into()))
}

impl From<MemoryPart> for ServerError {
    fn from(MemoryPart { position, size }: MemoryPart) -> Self {
        Self::Range { position, size }
    }
}

impl From<DiskPart> for ServerError {
    fn from(DiskPart { position, size }: DiskPart) -> Self {
        Self::Range { position, size }
    }
}
