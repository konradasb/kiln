//! The messages of the protocol, in the byte order of the host.

use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

/// The version of the protocol, in the flags of each message.
const VERSION: u32 = 1;

/// The bits of the version in the flags.
const VERSION_BITS: u32 = 0b11;

/// The flag of a reply.
const IS_REPLY: u32 = 1 << 2;

/// The flag of a request whose receiver must report the result.
const NEEDS_REPLY: u32 = 1 << 3;

/// The size of a [`Header`].
pub(crate) const HEADER_SIZE: usize = size_of::<Header>();

/// The maximum size of a received payload. The largest one is a configuration space.
pub(crate) const MAX_PAYLOAD: usize = 1024;

/// `VHOST_USER_F_PROTOCOL_FEATURES`: the back end supports [`protocol`] features. The bit is among
/// those of the device, but is not offered to the guest.
pub(crate) const HAS_PROTOCOL_FEATURES: u64 = 1 << 30;

/// `VHOST_F_LOG_ALL`: the back end logs its writes to the guest memory. Like the previous bit, it
/// is not offered to the guest.
pub(crate) const LOGS_WRITES: u64 = 1 << 26;

/// `VHOST_VRING_F_LOG`, a flag in [`QueueAddresses`]: the back end logs its writes to the used
/// ring.
pub(crate) const LOGS_USED_RING: u32 = 1 << 0;

/// The features of the protocol that the front end uses.
pub(crate) mod protocol {
    /// `MQ`: the back end reports its number of queues.
    pub(crate) const QUEUE_COUNT: u64 = 1 << 0;
    /// `LOG_SHMFD`: the back end can log its writes to a file.
    pub(crate) const WRITE_LOG: u64 = 1 << 1;
    /// `REPLY_ACK`: the back end reports the result of a request.
    pub(crate) const RESULTS: u64 = 1 << 3;
    /// `BACKEND_REQ`: the back end can send requests over a second socket.
    pub(crate) const BACK_END_REQUESTS: u64 = 1 << 5;
    /// `CONFIG`: the back end provides the configuration space.
    pub(crate) const CONFIGURATION: u64 = 1 << 9;
    /// `INFLIGHT_SHMFD`: the back end records the requests in flight in a file, which outlives it.
    pub(crate) const REQUEST_RECORD: u64 = 1 << 12;
    /// `DEVICE_STATE`: the back end can save and load its state.
    pub(crate) const DEVICE_STATE: u64 = 1 << 19;
    /// All of them.
    pub(crate) const ALL: u64 = QUEUE_COUNT
        | WRITE_LOG
        | RESULTS
        | BACK_END_REQUESTS
        | CONFIGURATION
        | REQUEST_RECORD
        | DEVICE_STATE;
}

/// A request of the front end.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Request {
    /// `GET_FEATURES`: returns the features of the device.
    Features,
    /// `SET_FEATURES`: sets the features that the driver has accepted.
    AcceptFeatures,
    /// `SET_OWNER`: starts the use of the connection.
    Begin,
    /// `SET_MEM_TABLE`: passes the guest memory.
    Memory,
    /// `SET_LOG_BASE`: passes the log for writes to the guest memory.
    WriteLog,
    /// `SET_VRING_NUM`: sets the size of a queue.
    QueueSize,
    /// `SET_VRING_ADDR`: sets the addresses of a queue.
    QueueAddresses,
    /// `SET_VRING_BASE`: sets the position of a queue.
    QueuePosition,
    /// `GET_VRING_BASE`: stops a queue, and returns its position.
    StopQueue,
    /// `SET_VRING_KICK`: passes the event for notifications of a queue, and starts the queue.
    StartQueue,
    /// `SET_VRING_CALL`: passes the event for interrupts of a queue.
    QueueInterrupt,
    /// `GET_PROTOCOL_FEATURES`: returns the features of the protocol.
    ProtocolFeatures,
    /// `SET_PROTOCOL_FEATURES`: selects the features of the protocol.
    AcceptProtocolFeatures,
    /// `GET_QUEUE_NUM`: returns the maximum number of queues.
    QueueCount,
    /// `SET_VRING_ENABLE`: enables or disables a queue.
    EnableQueue,
    /// `SET_BACKEND_REQ_FD`: passes the socket for requests of the back end.
    BackEndSocket,
    /// `GET_CONFIG`: returns the configuration space.
    Configuration,
    /// `GET_INFLIGHT_FD`: creates a record of the requests in flight.
    NewRecord,
    /// `SET_INFLIGHT_FD`: passes the record of the requests in flight.
    Record,
    /// `SET_DEVICE_STATE_FD`: passes a file for the state of the back end, and starts the transfer.
    StateTransfer,
    /// `CHECK_DEVICE_STATE`: returns the result of the transfer.
    StateCheck,
}

impl Request {
    /// Returns the number of the request.
    pub(crate) fn number(self) -> u32 {
        match self {
            Self::Features => 1,
            Self::AcceptFeatures => 2,
            Self::Begin => 3,
            Self::Memory => 5,
            Self::WriteLog => 6,
            Self::QueueSize => 8,
            Self::QueueAddresses => 9,
            Self::QueuePosition => 10,
            Self::StopQueue => 11,
            Self::StartQueue => 12,
            Self::QueueInterrupt => 13,
            Self::ProtocolFeatures => 15,
            Self::AcceptProtocolFeatures => 16,
            Self::QueueCount => 17,
            Self::EnableQueue => 18,
            Self::BackEndSocket => 21,
            Self::Configuration => 24,
            Self::NewRecord => 31,
            Self::Record => 32,
            Self::StateTransfer => 42,
            Self::StateCheck => 43,
        }
    }

    /// Returns the name of the request in the specification of the protocol.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Features => "GET_FEATURES",
            Self::AcceptFeatures => "SET_FEATURES",
            Self::Begin => "SET_OWNER",
            Self::Memory => "SET_MEM_TABLE",
            Self::WriteLog => "SET_LOG_BASE",
            Self::QueueSize => "SET_VRING_NUM",
            Self::QueueAddresses => "SET_VRING_ADDR",
            Self::QueuePosition => "SET_VRING_BASE",
            Self::StopQueue => "GET_VRING_BASE",
            Self::StartQueue => "SET_VRING_KICK",
            Self::QueueInterrupt => "SET_VRING_CALL",
            Self::ProtocolFeatures => "GET_PROTOCOL_FEATURES",
            Self::AcceptProtocolFeatures => "SET_PROTOCOL_FEATURES",
            Self::QueueCount => "GET_QUEUE_NUM",
            Self::EnableQueue => "SET_VRING_ENABLE",
            Self::BackEndSocket => "SET_BACKEND_REQ_FD",
            Self::Configuration => "GET_CONFIG",
            Self::NewRecord => "GET_INFLIGHT_FD",
            Self::Record => "SET_INFLIGHT_FD",
            Self::StateTransfer => "SET_DEVICE_STATE_FD",
            Self::StateCheck => "CHECK_DEVICE_STATE",
        }
    }
}

/// `VHOST_USER_BACKEND_CONFIG_CHANGE_MSG`, a request of the back end: the configuration space has
/// changed.
pub(crate) const CONFIGURATION_CHANGED: u32 = 2;

/// The start of each message.
#[derive(Clone, Copy, Debug, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
pub(crate) struct Header {
    /// The number of the request.
    pub(crate) request: u32,
    /// The version and the flags.
    flags: u32,
    /// The size of the payload.
    pub(crate) size: u32,
}

/// Whether the sender of a request waits for the result.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Answer {
    /// The receiver reports the result.
    Needed,
    /// The request has no result, or its reply is the result.
    NotNeeded,
}

impl Header {
    /// Returns the header of a request.
    pub(crate) fn of_request(request: u32, answer: Answer, size: u32) -> Self {
        let answer = match answer {
            Answer::Needed => NEEDS_REPLY,
            Answer::NotNeeded => 0,
        };
        Self {
            request,
            flags: VERSION | answer,
            size,
        }
    }

    /// Returns the header of the reply to a request.
    pub(crate) fn of_reply(request: u32, size: u32) -> Self {
        Self {
            request,
            flags: VERSION | IS_REPLY,
            size,
        }
    }

    /// Returns whether this is the header of a reply to a request with this number.
    pub(crate) fn is_reply_to(self, request: u32) -> bool {
        self.request == request && self.flags & (VERSION_BITS | IS_REPLY) == VERSION | IS_REPLY
    }

    /// Returns whether the sender waits for the result.
    pub(crate) fn needs_reply(self) -> bool {
        self.flags & NEEDS_REPLY != 0
    }
}

/// A number for a queue, or an answer with one.
#[derive(Clone, Copy, Debug, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
pub(crate) struct QueueNumber {
    /// The index of the queue.
    pub(crate) index: u32,
    /// The number.
    pub(crate) number: u32,
}

/// The addresses of a queue, as positions in the address space of the front end.
#[derive(Clone, Copy, Debug, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
pub(crate) struct QueueAddresses {
    /// The index of the queue.
    pub(crate) index: u32,
    /// The flags: [`LOGS_USED_RING`] or none.
    pub(crate) flags: u32,
    /// The descriptor table.
    pub(crate) descriptors: u64,
    /// The used ring.
    pub(crate) used: u64,
    /// The available ring.
    pub(crate) available: u64,
    /// The address of the used ring in the log, which is its guest address.
    pub(crate) log: u64,
}

/// The start of the payload for the guest memory.
#[derive(Clone, Copy, Debug, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
pub(crate) struct RegionCount {
    /// The number of regions.
    pub(crate) count: u32,
    /// Unused.
    pub(crate) padding: u32,
}

/// A region of guest memory, which is mapped from a file.
#[derive(Clone, Copy, Debug, Eq, FromBytes, Immutable, IntoBytes, KnownLayout, PartialEq)]
#[repr(C)]
pub(crate) struct Region {
    /// The address in the guest.
    pub(crate) guest_address: u64,
    /// The size.
    pub(crate) size: u64,
    /// The address in the front end, which the addresses of queues refer to.
    pub(crate) front_end_address: u64,
    /// The position in the file.
    pub(crate) file_position: u64,
}

/// The place of the log for writes to the guest memory in its file.
#[derive(Clone, Copy, Debug, Eq, FromBytes, Immutable, IntoBytes, KnownLayout, PartialEq)]
#[repr(C)]
pub(crate) struct LogPlace {
    /// The size of the log.
    pub(crate) size: u64,
    /// The position of the log.
    pub(crate) position: u64,
}

/// The direction in which the state of a back end is transferred.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Direction {
    /// From the back end to the front end.
    Save,
    /// From the front end to the back end.
    Load,
}

/// The parameters for the transfer of the state of a back end.
#[derive(Clone, Copy, Debug, Eq, FromBytes, Immutable, IntoBytes, KnownLayout, PartialEq)]
#[repr(C)]
pub(crate) struct StateTransfer {
    /// The number of the [`Direction`].
    direction: u32,
    /// The phase of the migration. Zero stands for a stopped device, and other values do not exist.
    phase: u32,
}

impl StateTransfer {
    /// Returns the parameters for a stopped device.
    pub(crate) fn new(direction: Direction) -> Self {
        let direction = match direction {
            Direction::Save => 0,
            Direction::Load => 1,
        };
        Self {
            direction,
            phase: 0,
        }
    }
}

/// The start of the payload for the configuration space.
#[derive(Clone, Copy, Debug, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
pub(crate) struct ConfigurationPart {
    /// The offset of the first byte.
    pub(crate) offset: u32,
    /// The number of bytes.
    pub(crate) size: u32,
    /// The flags, which only a write needs.
    pub(crate) flags: u32,
}

/// The description of a record of requests in flight.
#[derive(Clone, Copy, Debug, Eq, FromBytes, Immutable, IntoBytes, KnownLayout, PartialEq)]
#[repr(C)]
pub(crate) struct RecordLayout {
    /// The size of the record.
    pub(crate) size: u64,
    /// The position of the record in its file.
    pub(crate) position: u64,
    /// The number of queues.
    pub(crate) queue_count: u16,
    /// The size of the queues.
    pub(crate) queue_size: u16,
    /// Unused.
    pub(crate) padding: u32,
}
