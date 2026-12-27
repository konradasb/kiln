//! Ethernet, IPv4 and UDP headers.
//!
//! The parser ignores the checksums of the guest. With checksum offload, the guest does not compute
//! them. Frames are also passed in memory, where transmission errors do not occur.

use std::net::Ipv4Addr;

/// The Ethernet address of all machines.
pub(crate) const BROADCAST: [u8; 6] = [0xff; 6];

/// The MAC address of the server. The last four bytes are `kiln` in ASCII. Clients do not store it.
const HARDWARE_ADDRESS: [u8; 6] = [0x02, 0x00, b'k', b'i', b'l', b'n'];

/// The size of the Ethernet header.
const ETHERNET_SIZE: usize = 14;

/// The size of the IPv4 header without options.
const IPV4_SIZE: usize = 20;

/// The size of the UDP header.
const UDP_SIZE: usize = 8;

/// The `EtherType` of IPv4.
const IPV4: [u8; 2] = [0x08, 0x00];

/// The IP protocol number of UDP.
const UDP: u8 = 17;

/// The UDP port of a DHCP server.
const SERVER_PORT: u16 = 67;

/// The UDP port of a DHCP client.
const CLIENT_PORT: u16 = 68;

/// The hop limit of responses.
const HOP_LIMIT: u8 = 64;

/// Returns the DHCP message in a frame from a client.
pub(crate) fn request_in(frame: &[u8]) -> Option<&[u8]> {
    let (ethernet, packet) = frame.split_first_chunk::<ETHERNET_SIZE>()?;
    if !ethernet.starts_with(&BROADCAST) || !ethernet.ends_with(&IPV4) {
        return None;
    }
    let (ip, rest) = packet.split_first_chunk::<IPV4_SIZE>()?;
    // The flag for more fragments, and the offset of this fragment.
    let fragment = u16::from_be_bytes([ip[6], ip[7]]) & 0x3fff;
    if ip[0] != 0x45 || fragment != 0 || ip[9] != UDP {
        return None;
    }
    let (udp, content) = rest.split_first_chunk::<UDP_SIZE>()?;
    if u16::from_be_bytes([udp[2], udp[3]]) != SERVER_PORT {
        return None;
    }
    // The frame can contain padding after the datagram.
    let size = usize::from(u16::from_be_bytes([udp[4], udp[5]]));
    content.get(..size.checked_sub(UDP_SIZE)?)
}

/// Returns the frame with a DHCP message from `server` to the client. The client may not have an
/// address yet, so the frame is addressed to all machines.
pub(crate) fn with_response(server: Ipv4Addr, message: &[u8]) -> Option<Vec<u8>> {
    let udp_size = u16::try_from(message.len().checked_add(UDP_SIZE)?).ok()?;
    let packet_size = udp_size.checked_add(u16::try_from(IPV4_SIZE).ok()?)?;
    let mut ip = [0; IPV4_SIZE];
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&packet_size.to_be_bytes());
    ip[8] = HOP_LIMIT;
    ip[9] = UDP;
    ip[12..16].copy_from_slice(&server.octets());
    ip[16..].copy_from_slice(&Ipv4Addr::BROADCAST.octets());
    let sum = checksum(&ip);
    ip[10..12].copy_from_slice(&sum);

    let mut frame = Vec::with_capacity(ETHERNET_SIZE.checked_add(packet_size.into())?);
    frame.extend(BROADCAST);
    frame.extend(HARDWARE_ADDRESS);
    frame.extend(IPV4);
    frame.extend(ip);
    frame.extend(SERVER_PORT.to_be_bytes());
    frame.extend(CLIENT_PORT.to_be_bytes());
    frame.extend(udp_size.to_be_bytes());
    // The checksum 0 means that there is none, which only IPv4 allows.
    frame.extend([0; 2]);
    frame.extend(message);
    Some(frame)
}

/// Returns the checksum of an IPv4 header.
pub(crate) fn checksum(header: &[u8; IPV4_SIZE]) -> [u8; 2] {
    let words = header.as_chunks().0.iter();
    let sum = words.fold(0_u16, |sum, word| {
        let (sum, carry) = sum.overflowing_add(u16::from_be_bytes(*word));
        sum.wrapping_add(carry.into())
    });
    (!sum).to_be_bytes()
}
