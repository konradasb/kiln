//! Complete frames with a UDP datagram.

use std::net::SocketAddrV4;

use crate::{ETHERNET_SIZE, Fragmentation, IPV4_SIZE, Ipv4Header, UDP_SIZE, ether_type, protocol};

/// The hop limit of all datagrams.
const HOP_LIMIT: u8 = 64;

/// A UDP datagram in one Ethernet frame.
#[derive(Clone, Copy, Debug)]
pub struct UdpFrame<'content> {
    /// The MAC address of the sender.
    pub sender_card: [u8; 6],
    /// The MAC address of the receiver.
    pub receiver_card: [u8; 6],
    /// The IP address and the port of the sender.
    pub sender: SocketAddrV4,
    /// The IP address and the port of the receiver.
    pub receiver: SocketAddrV4,
    /// The content of the datagram.
    pub content: &'content [u8],
}

impl UdpFrame<'_> {
    /// Returns the frame, without a virtio-net header. Returns `None` if the content is too large
    /// for an IPv4 packet.
    #[must_use]
    pub fn to_bytes(&self) -> Option<Vec<u8>> {
        let udp_size = u16::try_from(self.content.len().checked_add(UDP_SIZE)?).ok()?;
        let packet_size = udp_size.checked_add(u16::try_from(IPV4_SIZE).ok()?)?;
        let ip = Ipv4Header {
            packet_size,
            fragmentation: Fragmentation::Allowed,
            hop_limit: HOP_LIMIT,
            protocol: protocol::UDP,
            sender: *self.sender.ip(),
            receiver: *self.receiver.ip(),
        };
        let mut frame = Vec::with_capacity(ETHERNET_SIZE.checked_add(packet_size.into())?);
        frame.extend(self.receiver_card);
        frame.extend(self.sender_card);
        frame.extend(ether_type::IPV4);
        frame.extend(ip.to_bytes());
        frame.extend(self.sender.port().to_be_bytes());
        frame.extend(self.receiver.port().to_be_bytes());
        frame.extend(udp_size.to_be_bytes());
        // The checksum 0 means that there is none, which only IPv4 allows.
        frame.extend([0; 2]);
        frame.extend(self.content);
        Some(frame)
    }
}
