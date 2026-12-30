//! Requests of the driver, and the responses.

use kiln_memory::{GuestMemory, Plugged};
use kiln_units::{ByteSize, GuestAddress};
use kiln_virtio::{Chain, QueueError};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

/// The layout of a request (`struct virtio_mem_req`).
#[derive(Clone, Copy, Debug, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct RequestLayout {
    /// The type of the request.
    kind: u16,
    /// Padding.
    padding: [u16; 3],
    /// The address of the first block, for requests about specific blocks.
    address: u64,
    /// The number of blocks.
    count: u16,
    /// Padding.
    more_padding: [u16; 3],
}

/// The layout of a response (`struct virtio_mem_resp`).
#[derive(Clone, Copy, Debug, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct AnswerLayout {
    /// The type of the response.
    kind: u16,
    /// Padding.
    padding: [u16; 3],
    /// The state of the blocks, for a state request.
    state: u16,
}

/// The size of a response, in bytes.
const ANSWER_SIZE: u32 = 10;
const _: () = assert!(size_of::<AnswerLayout>() == 10);

/// A range of consecutive blocks from a request. The address is not validated yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct BlockRange {
    /// The address of the first block.
    pub(crate) start: GuestAddress,
    /// The number of blocks.
    pub(crate) count: u16,
}

/// A request of the driver.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Request {
    /// Plug blocks.
    Plug(BlockRange),
    /// Unplug blocks.
    Unplug(BlockRange),
    /// Unplug all blocks.
    UnplugAll,
    /// Query whether blocks are plugged.
    State(BlockRange),
    /// An unknown request type.
    Unknown,
}

/// The response to a request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Answer {
    /// Success.
    Done,
    /// The state of the blocks.
    State(Plugged),
    /// The guest would exceed the requested size.
    Refused,
    /// The host cannot fulfil the request at the moment.
    Busy,
    /// The blocks do not exist, or have the wrong state for the request.
    Invalid,
}

impl Request {
    /// Reads the request from a descriptor chain.
    pub(crate) fn read(memory: &GuestMemory, chain: &Chain) -> Result<Self, QueueError> {
        let request: RequestLayout = chain.readable().read(memory)?;
        let blocks = BlockRange {
            start: GuestAddress::new(u64::from_le(request.address)),
            count: u16::from_le(request.count),
        };
        Ok(match u16::from_le(request.kind) {
            0 => Self::Plug(blocks),
            1 => Self::Unplug(blocks),
            2 => Self::UnplugAll,
            3 => Self::State(blocks),
            _ => Self::Unknown,
        })
    }

    /// Returns whether the request plugs or unplugs blocks.
    pub(crate) fn changes_blocks(self) -> bool {
        match self {
            Self::Plug(_) | Self::Unplug(_) | Self::UnplugAll => true,
            Self::State(_) | Self::Unknown => false,
        }
    }
}

impl Answer {
    /// Checks that a descriptor chain has space for a response. This check precedes the operation,
    /// because a driver without a response would not know which blocks are plugged.
    pub(crate) fn check_room(chain: &Chain) -> Result<(), QueueError> {
        let size = ByteSize::from_bytes(ANSWER_SIZE.into());
        chain.writable().take(size).map(drop)
    }

    /// Writes the response to a descriptor chain, and returns its size in bytes.
    pub(crate) fn write(self, memory: &GuestMemory, chain: &Chain) -> Result<u32, QueueError> {
        let (kind, state) = match self {
            Self::Done | Self::State(Plugged::Entirely) => (0, 0),
            Self::State(Plugged::Nowhere) => (0, 1),
            Self::State(Plugged::Partly) => (0, 2),
            Self::Refused => (1, 0),
            Self::Busy => (2, 0),
            Self::Invalid => (3, 0),
        };
        let answer = AnswerLayout {
            kind: u16::to_le(kind),
            padding: [0; 3],
            state: u16::to_le(state),
        };
        chain.writable().write(memory, &answer)?;
        Ok(ANSWER_SIZE)
    }
}
