//! The packet format of virtio-vsock.

use kiln_units::ByteSize;
use zerocopy::{FromBytes, Immutable, IntoBytes};

/// The CID of the host.
const HOST_CID: u64 = 2;

/// The type of stream sockets.
const STREAM: u16 = 1;

/// The size of the packet header.
pub(crate) const HEADER_SIZE: ByteSize = ByteSize::from_usize(size_of::<Header>());

/// The ports of both sides, which identify a connection.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Ports {
    /// The host port.
    pub(crate) host: u32,
    /// The guest port.
    pub(crate) guest: u32,
}

/// The operation of a packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Operation {
    /// Requests a connection.
    Request,
    /// Accepts a connection.
    Response,
    /// Terminates or refuses a connection immediately.
    Reset,
    /// Announces that the sender will not send or receive any more data.
    Shutdown,
    /// Transfers data.
    Data,
    /// Announces the credit of the sender.
    CreditUpdate,
    /// Requests a credit update.
    CreditRequest,
}

impl Operation {
    /// All operations in the order of their numbers, starting at 1.
    const ALL: [Self; 7] = [
        Self::Request,
        Self::Response,
        Self::Reset,
        Self::Shutdown,
        Self::Data,
        Self::CreditUpdate,
        Self::CreditRequest,
    ];

    /// Returns the number of the operation.
    fn number(self) -> u16 {
        match self {
            Self::Request => 1,
            Self::Response => 2,
            Self::Reset => 3,
            Self::Shutdown => 4,
            Self::Data => 5,
            Self::CreditUpdate => 6,
            Self::CreditRequest => 7,
        }
    }
}

/// The credit of one side, which determines how much data the other side may send.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Credit {
    /// The size of the receive buffer.
    pub(crate) allocated: u32,
    /// The number of bytes consumed from the buffer so far, modulo 2^32.
    pub(crate) forwarded: u32,
}

/// Shutdown flag: the sender of the packet will receive no more data.
pub(crate) const NO_MORE_RECEIVED: u32 = 1;

/// Shutdown flag: the sender of the packet will send no more data.
pub(crate) const NO_MORE_SENT: u32 = 2;

/// The packet header.
#[derive(Clone, Copy, Debug, Eq, FromBytes, Immutable, IntoBytes, PartialEq)]
#[repr(C, packed(4))]
pub(crate) struct Header {
    /// The CID of the sender.
    source_cid: u64,
    /// The CID of the receiver.
    destination_cid: u64,
    /// The port of the sender.
    source_port: u32,
    /// The port of the receiver.
    destination_port: u32,
    /// The size of the data after the header.
    pub(crate) size: u32,
    /// The socket type.
    socket_type: u16,
    /// The operation.
    operation: u16,
    /// The shutdown flags.
    pub(crate) flags: u32,
    /// The size of the receive buffer of the sender.
    allocated: u32,
    /// The number of bytes that the sender consumed from its receive buffer.
    forwarded: u32,
}

impl Header {
    /// Creates the header of a packet for the guest, without data or flags.
    pub(crate) fn to_guest(guest_cid: u32, ports: Ports, operation: Operation) -> Self {
        Self {
            source_cid: HOST_CID,
            destination_cid: guest_cid.into(),
            source_port: ports.host,
            destination_port: ports.guest,
            size: 0,
            socket_type: STREAM,
            operation: operation.number(),
            flags: 0,
            allocated: 0,
            forwarded: 0,
        }
    }

    /// Returns the header with these flags and this data size.
    pub(crate) fn with_content(self, flags: u32, size: u32) -> Self {
        Self {
            size,
            flags,
            ..self
        }
    }

    /// Returns the header with this credit of the host.
    pub(crate) fn with_credit(self, credit: Credit) -> Self {
        Self {
            allocated: credit.allocated,
            forwarded: credit.forwarded,
            ..self
        }
    }

    /// Returns whether the source is this guest and the destination is the host.
    pub(crate) fn is_from_guest(&self, guest_cid: u32) -> bool {
        self.source_cid == u64::from(guest_cid) && self.destination_cid == HOST_CID
    }

    /// Returns the ports of a packet from the guest.
    pub(crate) fn ports_from_guest(&self) -> Ports {
        Ports {
            host: self.destination_port,
            guest: self.source_port,
        }
    }

    /// Returns the operation. Returns `None` if the operation or the socket type is unknown.
    pub(crate) fn operation(&self) -> Option<Operation> {
        let index = usize::from(self.operation).checked_sub(1)?;
        let operation = Operation::ALL.get(index).copied();
        operation.filter(|_| self.socket_type == STREAM)
    }

    /// Returns the credit of the sender.
    pub(crate) fn credit(&self) -> Credit {
        Credit {
            allocated: self.allocated,
            forwarded: self.forwarded,
        }
    }
}

#[cfg(test)]
impl Header {
    /// Creates the header of a packet from a guest.
    pub(crate) fn from_guest(guest_cid: u32, ports: Ports, operation: Operation) -> Self {
        Self {
            source_cid: guest_cid.into(),
            destination_cid: HOST_CID,
            source_port: ports.guest,
            destination_port: ports.host,
            ..Self::to_guest(guest_cid, ports, operation)
        }
    }

    /// Returns the ports of a packet to the guest.
    pub(crate) fn ports_to_guest(&self) -> Ports {
        Ports {
            host: self.source_port,
            guest: self.destination_port,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_layout_matches_the_specification() {
        let ports = Ports { host: 1, guest: 2 };
        let header = Header {
            size: 5,
            flags: 6,
            ..Header::to_guest(9, ports, Operation::Data)
        };
        let header = header.with_credit(Credit {
            allocated: 7,
            forwarded: 8,
        });
        let expected = [
            2, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 5, 0, 0, 0, 1,
            0, 5, 0, 6, 0, 0, 0, 7, 0, 0, 0, 8, 0, 0, 0,
        ];
        assert_eq!(header.as_bytes(), expected);
    }

    #[test]
    fn operations_match_their_numbers() {
        let ports = Ports { host: 1, guest: 2 };
        for operation in Operation::ALL {
            let header = Header::to_guest(3, ports, operation);
            assert_eq!(header.operation(), Some(operation));
            let other_type = Header {
                socket_type: 2,
                ..header
            };
            assert_eq!(other_type.operation(), None);
        }
        for number in [0, 8, u16::MAX] {
            let header = Header {
                operation: number,
                ..Header::to_guest(3, ports, Operation::Data)
            };
            assert_eq!(header.operation(), None);
        }
    }
}
