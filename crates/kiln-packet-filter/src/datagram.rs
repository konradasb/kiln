//! UDP datagrams between the guest and its name server.

use std::net::{Ipv4Addr, SocketAddrV4};

use kiln_packet_headers::{ETHERNET_SIZE, IPV4_SIZE, UDP_SIZE, UdpFrame, ether_type, protocol};

use crate::packet::VIRTIO_HEADER;

/// A complete UDP datagram in one frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Datagram<'frame> {
    /// The Ethernet header.
    ethernet: &'frame [u8; ETHERNET_SIZE],
    /// The address and the port of the sender.
    pub(crate) sender: SocketAddrV4,
    /// The address and the port of the receiver.
    pub(crate) receiver: SocketAddrV4,
    /// The content.
    pub(crate) content: &'frame [u8],
}

impl<'frame> Datagram<'frame> {
    /// Parses a frame, including its virtio-net header. Returns `None` if the frame does not
    /// consist of exactly one complete datagram.
    pub(crate) fn parse(frame: &'frame [u8]) -> Option<Self> {
        let (virtio, frame) = frame.split_first_chunk::<VIRTIO_HEADER>()?;
        // With segmentation offload, the host makes several datagrams of the content.
        if virtio[1] != 0 {
            return None;
        }
        let (ethernet, packet) = frame.split_first_chunk::<ETHERNET_SIZE>()?;
        if !ethernet.ends_with(&ether_type::IPV4) {
            return None;
        }
        let (ip, rest) = packet.split_first_chunk::<IPV4_SIZE>()?;
        let [
            version,
            _,
            size_high,
            size_low,
            _,
            _,
            fragment_high,
            fragment_low,
            ..,
        ] = *ip;
        // The flag for more fragments, and the offset of this fragment.
        let fragment = u16::from_be_bytes([fragment_high, fragment_low]) & 0x3fff;
        if version != 0x45 || fragment != 0 || ip[9] != protocol::UDP {
            return None;
        }
        // The frame can contain padding after the packet.
        let packet_size = usize::from(u16::from_be_bytes([size_high, size_low]));
        let datagram = rest.get(..packet_size.checked_sub(IPV4_SIZE)?)?;
        let (udp, content) = datagram.split_first_chunk::<UDP_SIZE>()?;
        let [from_high, from_low, to_high, to_low, udp_high, udp_low, ..] = *udp;
        if usize::from(u16::from_be_bytes([udp_high, udp_low])) != datagram.len() {
            return None;
        }
        let (rest, receiver) = ip.split_last_chunk::<4>()?;
        let (_, sender) = rest.split_last_chunk::<4>()?;
        Some(Self {
            ethernet,
            sender: SocketAddrV4::new(
                Ipv4Addr::from(*sender),
                u16::from_be_bytes([from_high, from_low]),
            ),
            receiver: SocketAddrV4::new(
                Ipv4Addr::from(*receiver),
                u16::from_be_bytes([to_high, to_low]),
            ),
            content,
        })
    }

    /// Returns a frame with a response from the receiver to the sender, without a virtio-net
    /// header. Returns `None` if the content is too large for a packet.
    pub(crate) fn reply(&self, content: &[u8]) -> Option<Vec<u8>> {
        let (receiver_card, rest) = self.ethernet.split_first_chunk()?;
        let frame = UdpFrame {
            sender_card: *receiver_card,
            receiver_card: *rest.first_chunk()?,
            sender: self.receiver,
            receiver: self.sender,
            content,
        };
        frame.to_bytes()
    }
}
