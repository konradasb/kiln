//! Requests of the driver, and the responses.

use kiln_memory::GuestMemory;
use kiln_units::ByteSize;
use kiln_virtio::{Chain, QueueError};

/// The size of a response, in bytes.
const ANSWER_SIZE: u32 = 4;

/// A request of the driver.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Request {
    /// Make all writes to the file durable.
    Flush,
    /// An unknown request type.
    Unknown,
}

/// The response to a request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Answer {
    /// All writes from before the request are durable.
    Done,
    /// Some writes may be lost, or the request type is unknown.
    Failed,
}

impl Request {
    /// Reads a request from a descriptor chain. Fails if the chain has no space for the response,
    /// so that the device does no work for such a request.
    pub(crate) fn read(memory: &GuestMemory, chain: &Chain) -> Result<Self, QueueError> {
        let room = ByteSize::from_bytes(ANSWER_SIZE.into());
        chain.writable().take(room)?;
        let kind: u32 = chain.readable().read(memory)?;
        Ok(match u32::from_le(kind) {
            0 => Self::Flush,
            _ => Self::Unknown,
        })
    }
}

impl Answer {
    /// Writes the response to a descriptor chain, and returns its size in bytes.
    pub(crate) fn write(self, memory: &GuestMemory, chain: &Chain) -> Result<u32, QueueError> {
        let value: u32 = match self {
            Self::Done => 0,
            Self::Failed => 1,
        };
        chain.writable().write(memory, &value.to_le())?;
        Ok(ANSWER_SIZE)
    }
}
