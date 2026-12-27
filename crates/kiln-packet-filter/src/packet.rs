//! Parser for the headers of a frame.

use std::net::Ipv4Addr;

/// The size of the virtio-net header before each frame.
pub(crate) const VIRTIO_HEADER: usize = 12;

/// The size of the Ethernet header.
pub(crate) const ETHERNET_HEADER: usize = 14;

/// The size of the IPv4 header without options.
pub(crate) const IPV4_HEADER: usize = 20;

/// The size of the examined part of the TCP, UDP or ICMP header, which ends after the TCP flags.
const MESSAGE_START: usize = 14;

/// The number of bytes that the filter examines, including the virtio-net header.
pub const HEAD_SIZE: usize = VIRTIO_HEADER + ETHERNET_HEADER + IPV4_HEADER + MESSAGE_START;

/// The offset of the TCP, UDP or ICMP header from the start of the Ethernet header.
const MESSAGE: u16 = 34;

/// The virtio-net flag for a frame whose checksum the host must compute.
const NEEDS_CHECKSUM: u8 = 1;

/// `EtherType` values.
pub(crate) mod kind {
    /// IPv4.
    pub(crate) const IPV4: [u8; 2] = [0x08, 0x00];
    /// ARP.
    pub(super) const ADDRESS_RESOLUTION: [u8; 2] = [0x08, 0x06];
}

/// IP protocol numbers.
mod protocol {
    /// ICMP.
    pub(super) const ICMP: u8 = 1;
    /// TCP.
    pub(super) const TCP: u8 = 6;
    /// UDP.
    pub(super) const UDP: u8 = 17;
}

/// The IP protocol number of UDP.
pub(crate) const UDP: u8 = protocol::UDP;

/// The DNS port.
pub(crate) const NAME_SERVER_PORT: u16 = 53;

/// The contents of a frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Packet {
    /// An ARP request or reply, which is never forwarded to another network.
    AddressResolution,
    /// An IPv4 packet.
    Ipv4 {
        /// The destination address.
        receiver: Ipv4Addr,
        /// The contents.
        message: Message,
    },
}

/// The contents of an IPv4 packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Message {
    /// A TCP segment.
    Tcp {
        /// The destination port.
        port: u16,
        /// Whether the segment opens a connection.
        is_beginning: bool,
    },
    /// A UDP datagram.
    Udp {
        /// The destination port.
        port: u16,
    },
    /// An ICMP echo reply.
    EchoReply,
    /// Any other protocol, or a fragment other than the first, whose port is unknown.
    Other,
}

impl Packet {
    /// Parses the start of a frame, including the virtio-net header. Returns `None` if the type of
    /// the frame is unknown, or its contents could circumvent the filter.
    pub(crate) fn parse(head: &[u8]) -> Option<Self> {
        let (virtio, frame) = head.split_first_chunk::<VIRTIO_HEADER>()?;
        let (ethernet, packet) = frame.split_first_chunk::<ETHERNET_HEADER>()?;
        let [.., kind_high, kind_low] = *ethernet;
        match [kind_high, kind_low] {
            // The host would write a checksum into the ARP message.
            kind::ADDRESS_RESOLUTION if virtio[0] & NEEDS_CHECKSUM == 0 => {
                Some(Self::AddressResolution)
            }
            kind::IPV4 => {
                let (ip, message) = packet.split_first_chunk::<IPV4_HEADER>()?;
                // IP options can redirect a packet (source routing). No common software needs them.
                if ip[0] != 0x45 {
                    return None;
                }
                let [.., a, b, c, d] = *ip;
                // The fragment offset.
                let offset = u16::from_be_bytes([ip[6], ip[7]]) & 0x1fff;
                let message = if offset == 0 {
                    Message::parse(ip[9], message)?
                } else {
                    Message::Other
                };
                message.allows_checksum(virtio).then_some(Self::Ipv4 {
                    receiver: Ipv4Addr::new(a, b, c, d),
                    message,
                })
            }
            _ => None,
        }
    }
}

impl Message {
    /// Parses the start of a message. Returns `None` if the header is incomplete.
    fn parse(protocol: u8, bytes: &[u8]) -> Option<Self> {
        Some(match protocol {
            protocol::TCP => {
                /// Set in the first segment of each direction.
                const SYN: u8 = 0x02;
                /// Set in all segments except the first segment of a connection.
                const ACK: u8 = 0x10;
                let header = bytes.first_chunk::<MESSAGE_START>()?;
                Self::Tcp {
                    port: u16::from_be_bytes([header[2], header[3]]),
                    is_beginning: header[13] & (SYN | ACK) == SYN,
                }
            }
            protocol::UDP => {
                let [_, _, high, low] = *bytes.first_chunk()?;
                Self::Udp {
                    port: u16::from_be_bytes([high, low]),
                }
            }
            protocol::ICMP if *bytes.first()? == 0 => Self::EchoReply,
            _ => Self::Other,
        })
    }

    /// Returns whether the checksum request in the virtio-net header is safe. The guest specifies
    /// the offset at which the host writes the checksum. The host does so after all filters. With
    /// an arbitrary offset, a guest could change the address or the port of a permitted packet.
    fn allows_checksum(self, virtio: &[u8; VIRTIO_HEADER]) -> bool {
        if virtio[0] & NEEDS_CHECKSUM == 0 {
            return true;
        }
        let start = u16::from_le_bytes([virtio[6], virtio[7]]);
        let offset = u16::from_le_bytes([virtio[8], virtio[9]]);
        let place = match self {
            Self::Tcp { .. } => 16,
            Self::Udp { .. } => 6,
            Self::EchoReply | Self::Other => return false,
        };
        (start, offset) == (MESSAGE, place)
    }

    /// Returns whether the message is a reply, that is, does not start an exchange.
    pub(crate) fn is_answer(self) -> bool {
        match self {
            Self::Tcp { is_beginning, .. } => !is_beginning,
            Self::EchoReply => true,
            Self::Udp { .. } | Self::Other => false,
        }
    }

    /// Returns whether the destination port is that of DNS.
    pub(crate) fn asks_name_server(self) -> bool {
        match self {
            Self::Tcp { port, .. } | Self::Udp { port } => port == NAME_SERVER_PORT,
            Self::EchoReply | Self::Other => false,
        }
    }
}
