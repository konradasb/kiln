//! Headers of Ethernet, ARP, IPv4 and TCP.
//!
//! The parser reads only the fields that the service needs, and ignores the checksums of the guest.
//! With checksum offload, the guest does not compute them. Frames are also passed in memory, where
//! transmission errors do not occur.

use std::net::Ipv4Addr;

use crate::ADDRESS;

/// A MAC address.
type HardwareAddress = [u8; 6];

/// The MAC address of the service in ARP replies. The last four bytes are `kiln` in ASCII.
const HARDWARE_ADDRESS: HardwareAddress = [0x02, 0x00, b'k', b'i', b'l', b'n'];

/// The size of the Ethernet header.
const ETHERNET_SIZE: usize = 14;

/// The size of the IPv4 header without options.
const IPV4_SIZE: usize = 20;

/// The size of the TCP header without options.
const TCP_SIZE: usize = 20;

/// The `EtherType` of IPv4.
const IPV4: [u8; 2] = [0x08, 0x00];

/// The `EtherType` of ARP.
const ARP: [u8; 2] = [0x08, 0x06];

/// The IP protocol number of TCP.
const TCP: u8 = 6;

/// The hop limit of responses. With a value of one, the guest cannot forward them, for example to
/// containers with a separate network.
const HOP_LIMIT: u8 = 1;

/// TCP flags.
pub(crate) mod flags {
    /// The sender has finished sending.
    pub(crate) const FIN: u8 = 0x01;
    /// The segment opens a connection.
    pub(crate) const SYN: u8 = 0x02;
    /// The connection does not exist, or is aborted.
    pub(crate) const RST: u8 = 0x04;
    /// The receiver should deliver the data immediately.
    pub(crate) const PSH: u8 = 0x08;
    /// The acknowledgment number is valid.
    pub(crate) const ACK: u8 = 0x10;
}

/// The addresses of a connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Peer {
    /// The MAC address of the guest.
    card: HardwareAddress,
    /// The MAC address to which the guest sent the frame. With a default route, this is the address
    /// of the router.
    own_card: HardwareAddress,
    /// The IP address of the guest.
    address: Ipv4Addr,
    /// The port of the guest.
    port: u16,
    /// The port of the service.
    own_port: u16,
}

/// A TCP segment in either direction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Segment<'frame> {
    /// The sequence number of the first byte, or of the SYN or FIN flag.
    pub(crate) sequence: u32,
    /// The sequence number that the sender expects next.
    pub(crate) acknowledgment: u32,
    /// The flags.
    pub(crate) flags: u8,
    /// The receive window of the sender in bytes.
    pub(crate) window: u16,
    /// The maximum segment size that the sender accepts. The option is present only in the first
    /// segment.
    pub(crate) max_segment_size: Option<u16>,
    /// The data.
    pub(crate) payload: &'frame [u8],
}

/// A frame from the guest for the service.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Incoming<'frame> {
    /// An ARP request for the MAC address of the service.
    Question {
        /// The MAC address of the sender.
        card: HardwareAddress,
        /// The IP address of the sender, or zero.
        address: Ipv4Addr,
    },
    /// A TCP segment.
    Segment(Peer, Segment<'frame>),
}

/// Returns whether a frame with these first bytes is addressed to the service.
pub(crate) fn is_for_service(head: &[u8]) -> bool {
    let receiver = match head.get(12..ETHERNET_SIZE) {
        Some(kind) if kind == IPV4 => head.get(30..34),
        Some(kind) if kind == ARP => head.get(38..42),
        _ => None,
    };
    receiver == Some(&ADDRESS.octets())
}

impl<'frame> Incoming<'frame> {
    /// Parses a frame for the service. Returns `None` if the frame requires no response.
    pub(crate) fn parse(frame: &'frame [u8]) -> Option<Self> {
        if !is_for_service(frame) {
            return None;
        }
        let (ethernet, packet) = frame.split_first_chunk::<ETHERNET_SIZE>()?;
        let (receiver, rest) = ethernet.split_first_chunk()?;
        let (card, kind) = rest.split_first_chunk()?;
        if kind == ARP {
            return Self::parse_question(packet);
        }
        // A multicast address is not valid as the sender of the response.
        let is_group = receiver[0] & 1 == 1;
        let own_card = if is_group {
            HARDWARE_ADDRESS
        } else {
            *receiver
        };

        let ip = packet.first_chunk::<IPV4_SIZE>()?;
        let size = usize::from(u16::from_be_bytes([ip[2], ip[3]]));
        // The fragment offset and the flags, except for "don't fragment".
        let part = u16::from_be_bytes([ip[6], ip[7]]) & 0xbfff;
        if ip[0] != 0x45 || part != 0 || ip[9] != TCP {
            return None;
        }
        let message = packet.get(IPV4_SIZE..size)?;
        let ports = message.first_chunk::<4>()?;
        let peer = Peer {
            card: *card,
            own_card,
            address: Ipv4Addr::new(ip[12], ip[13], ip[14], ip[15]),
            port: u16::from_be_bytes([ports[0], ports[1]]),
            own_port: u16::from_be_bytes([ports[2], ports[3]]),
        };
        Some(Self::Segment(peer, Segment::parse(message)?))
    }

    /// Parses an ARP request.
    fn parse_question(packet: &[u8]) -> Option<Self> {
        /// The address types, the address sizes and the operation "request".
        const QUESTION: [u8; 8] = [0, 1, 8, 0, 6, 4, 0, 1];
        let (kind, rest) = packet.split_first_chunk::<8>()?;
        let (card, rest) = rest.split_first_chunk()?;
        let address: &[u8; 4] = rest.first_chunk()?;
        (*kind == QUESTION).then_some(Self::Question {
            card: *card,
            address: Ipv4Addr::from(*address),
        })
    }
}

impl<'frame> Segment<'frame> {
    /// Parses a segment.
    fn parse(message: &'frame [u8]) -> Option<Self> {
        let header = message.first_chunk::<TCP_SIZE>()?;
        let number = |at: usize| Some(u32::from_be_bytes(*header.get(at..)?.first_chunk()?));
        let header_size = usize::from(header[12] >> 4).saturating_mul(4);
        let options = message.get(TCP_SIZE..header_size)?;
        Some(Self {
            sequence: number(4)?,
            acknowledgment: number(8)?,
            flags: header[13],
            window: u16::from_be_bytes([header[14], header[15]]),
            max_segment_size: max_segment_size(options),
            payload: message.get(header_size..)?,
        })
    }

    /// Returns whether the segment has at least one of these flags.
    pub(crate) fn has(&self, flags: u8) -> bool {
        self.flags & flags != 0
    }

    /// Returns whether the segment opens a connection.
    pub(crate) fn is_beginning(&self) -> bool {
        self.flags & (flags::SYN | flags::ACK | flags::RST) == flags::SYN
    }

    /// Returns the RST segment for a segment that does not belong to a connection.
    pub(crate) fn refusal(&self) -> Segment<'static> {
        let (sequence, acknowledgment, flags) = if self.has(flags::ACK) {
            (self.acknowledgment, 0, flags::RST)
        } else {
            let size = u32::try_from(self.payload.len()).unwrap_or(0);
            let counted = u32::from(self.has(flags::SYN)).wrapping_add(self.has(flags::FIN).into());
            let end = self.sequence.wrapping_add(size).wrapping_add(counted);
            (0, end, flags::RST | flags::ACK)
        };
        Segment {
            sequence,
            acknowledgment,
            flags,
            window: 0,
            max_segment_size: None,
            payload: &[],
        }
    }
}

/// Returns the maximum segment size from the options of a segment.
fn max_segment_size(mut options: &[u8]) -> Option<u16> {
    /// The end of the list.
    const END: u8 = 0;
    /// Padding.
    const NOTHING: u8 = 1;
    /// The maximum segment size.
    const MAX_SEGMENT_SIZE: u8 = 2;
    loop {
        options = match *options {
            [] | [END, ..] => return None,
            [NOTHING, ref rest @ ..] => rest,
            [MAX_SEGMENT_SIZE, 4, high, low, ..] => return Some(u16::from_be_bytes([high, low])),
            // The size of an option includes its first two bytes. A smaller value would cause an
            // endless loop.
            [_, size, ..] if size >= 2 => options.get(usize::from(size)..)?,
            _ => return None,
        };
    }
}

/// Returns the ARP reply with the MAC address of the service.
pub(crate) fn tell_card(card: HardwareAddress, address: Ipv4Addr) -> Vec<u8> {
    /// The address types, the address sizes and the operation "reply".
    const ANSWER: [u8; 8] = [0, 1, 8, 0, 6, 4, 0, 2];
    let mut frame = Vec::with_capacity(42);
    frame.extend(card);
    frame.extend(HARDWARE_ADDRESS);
    frame.extend(ARP);
    frame.extend(ANSWER);
    frame.extend(HARDWARE_ADDRESS);
    frame.extend(ADDRESS.octets());
    frame.extend(card);
    frame.extend(address.octets());
    frame
}

impl Peer {
    /// Returns the destination port.
    pub(crate) fn own_port(&self) -> u16 {
        self.own_port
    }

    /// Returns the frame that carries a segment to the guest. The payload must fit into one packet.
    pub(crate) fn frame(&self, segment: &Segment<'_>) -> Vec<u8> {
        let message = self.message(segment);
        let size = u16::try_from(message.len().saturating_add(IPV4_SIZE)).unwrap_or(u16::MAX);
        let [size_high, size_low] = size.to_be_bytes();
        // The flag 0x40 means "don't fragment".
        let mut ip = [
            0x45, 0, size_high, size_low, 0, 0, 0x40, 0, HOP_LIMIT, TCP, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0,
        ];
        ip[12..16].copy_from_slice(&ADDRESS.octets());
        ip[16..].copy_from_slice(&self.address.octets());
        let sum = checksum(&[&ip]);
        ip[10..12].copy_from_slice(&sum);

        let mut frame = Vec::with_capacity(
            ETHERNET_SIZE
                .saturating_add(IPV4_SIZE)
                .saturating_add(message.len()),
        );
        frame.extend(self.card);
        frame.extend(self.own_card);
        frame.extend(IPV4);
        frame.extend(ip);
        frame.extend(message);
        frame
    }

    /// Returns the TCP header and the payload of a segment.
    fn message(&self, segment: &Segment<'_>) -> Vec<u8> {
        let options = segment.max_segment_size.map(|size| {
            let [high, low] = size.to_be_bytes();
            [2, 4, high, low]
        });
        let options = options.as_ref().map_or(&[][..], |options| options);
        // The upper four bits contain the header size in units of four bytes.
        let header_size = if options.is_empty() { 0x50 } else { 0x60 };
        let mut message = Vec::with_capacity(segment.payload.len().saturating_add(24));
        message.extend(self.own_port.to_be_bytes());
        message.extend(self.port.to_be_bytes());
        message.extend(segment.sequence.to_be_bytes());
        message.extend(segment.acknowledgment.to_be_bytes());
        message.extend([header_size, segment.flags]);
        message.extend(segment.window.to_be_bytes());
        message.extend([0; 4]);
        message.extend(options);
        message.extend(segment.payload);
        let size = u16::try_from(message.len()).unwrap_or(u16::MAX);
        let sum = checksum(&[
            &ADDRESS.octets(),
            &self.address.octets(),
            &u16::from(TCP).to_be_bytes(),
            &size.to_be_bytes(),
            &message,
        ]);
        if let Some(place) = message.get_mut(16..18) {
            place.copy_from_slice(&sum);
        }
        message
    }
}

/// Returns the Internet checksum of the concatenated parts. Only the last part may have an odd
/// size.
fn checksum(parts: &[&[u8]]) -> [u8; 2] {
    let words = parts.iter().flat_map(|part| part.chunks(2));
    // The sum cannot overflow, because a packet has at most 64 KiB.
    let sum = words.fold(0_u32, |sum, word| {
        let word = u16::from_be_bytes([word[0], word.get(1).copied().unwrap_or(0)]);
        sum.wrapping_add(word.into())
    });
    let [a, b, c, d] = sum.to_be_bytes();
    let (high, low) = (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d]));
    let (folded, carry) = high.overflowing_add(low);
    let folded = folded.wrapping_add(carry.into());
    (!folded).to_be_bytes()
}

#[cfg(test)]
pub(crate) mod tests;
