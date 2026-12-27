//! UDP datagrams between the guest and its name server.

use std::net::{Ipv4Addr, SocketAddrV4};

use crate::packet::{ETHERNET_HEADER, IPV4_HEADER, UDP, VIRTIO_HEADER, kind};

/// The size of the UDP header.
const UDP_HEADER: usize = 8;

/// The number of routers that a response may pass.
const HOP_LIMIT: u8 = 64;

/// A complete UDP datagram in one frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Datagram<'frame> {
    /// The Ethernet header.
    ethernet: &'frame [u8; ETHERNET_HEADER],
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
        let (ethernet, packet) = frame.split_first_chunk::<ETHERNET_HEADER>()?;
        if !ethernet.ends_with(&kind::IPV4) {
            return None;
        }
        let (ip, rest) = packet.split_first_chunk::<IPV4_HEADER>()?;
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
        if version != 0x45 || fragment != 0 || ip[9] != UDP {
            return None;
        }
        // The frame can contain padding after the packet.
        let packet_size = usize::from(u16::from_be_bytes([size_high, size_low]));
        let datagram = rest.get(..packet_size.checked_sub(IPV4_HEADER)?)?;
        let (udp, content) = datagram.split_first_chunk::<UDP_HEADER>()?;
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
        let udp_size = u16::try_from(content.len().checked_add(UDP_HEADER)?).ok()?;
        let packet_size = u16::try_from(IPV4_HEADER).ok()?.checked_add(udp_size)?;
        let mut ip = [0; IPV4_HEADER];
        ip[0] = 0x45;
        ip[2..4].copy_from_slice(&packet_size.to_be_bytes());
        ip[8] = HOP_LIMIT;
        ip[9] = UDP;
        ip[12..16].copy_from_slice(&self.receiver.ip().octets());
        ip[16..].copy_from_slice(&self.sender.ip().octets());
        let checksum = checksum(&ip);
        ip[10..12].copy_from_slice(&checksum);
        let (receiver_card, sender_card) = self.ethernet.split_first_chunk::<6>()?;
        let mut frame = Vec::with_capacity(ETHERNET_HEADER.checked_add(packet_size.into())?);
        frame.extend(sender_card.get(..6)?);
        frame.extend(receiver_card);
        frame.extend(kind::IPV4);
        frame.extend(ip);
        frame.extend(self.receiver.port().to_be_bytes());
        frame.extend(self.sender.port().to_be_bytes());
        frame.extend(udp_size.to_be_bytes());
        // The checksum 0 means that there is none, which only IPv4 allows.
        frame.extend([0; 2]);
        frame.extend(content);
        Some(frame)
    }
}

/// Returns the checksum of an IPv4 header.
fn checksum(header: &[u8; IPV4_HEADER]) -> [u8; 2] {
    let words = header
        .as_chunks()
        .0
        .iter()
        .map(|word| u16::from_be_bytes(*word));
    let sum = words.fold(0_u16, |sum, word| {
        let (sum, carry) = sum.overflowing_add(word);
        sum.wrapping_add(carry.into())
    });
    (!sum).to_be_bytes()
}
