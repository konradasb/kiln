//! Ethernet, IPv4 and UDP headers.
//!
//! The parser ignores the checksums of the guest. With checksum offload, the guest does not compute
//! them. Frames are also passed in memory, where transmission errors do not occur.

use std::net::{Ipv4Addr, SocketAddrV4};

use kiln_packet_headers::{ETHERNET_SIZE, IPV4_SIZE, UDP_SIZE, UdpFrame, ether_type, protocol};

/// The Ethernet address of all machines.
pub(crate) const BROADCAST: [u8; 6] = [0xff; 6];

/// The MAC address of the server. The last four bytes are `kiln` in ASCII. Clients do not store it.
const HARDWARE_ADDRESS: [u8; 6] = [0x02, 0x00, b'k', b'i', b'l', b'n'];

/// The UDP port of a DHCP server.
const SERVER_PORT: u16 = 67;

/// The UDP port of a DHCP client.
const CLIENT_PORT: u16 = 68;

/// Returns the DHCP message in a frame from a client.
pub(crate) fn request_in(frame: &[u8]) -> Option<&[u8]> {
    let (ethernet, packet) = frame.split_first_chunk::<ETHERNET_SIZE>()?;
    if !ethernet.starts_with(&BROADCAST) || !ethernet.ends_with(&ether_type::IPV4) {
        return None;
    }
    let (ip, rest) = packet.split_first_chunk::<IPV4_SIZE>()?;
    // The flag for more fragments, and the offset of this fragment.
    let fragment = u16::from_be_bytes([ip[6], ip[7]]) & 0x3fff;
    if ip[0] != 0x45 || fragment != 0 || ip[9] != protocol::UDP {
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
    let frame = UdpFrame {
        sender_card: HARDWARE_ADDRESS,
        receiver_card: BROADCAST,
        sender: SocketAddrV4::new(server, SERVER_PORT),
        receiver: SocketAddrV4::new(Ipv4Addr::BROADCAST, CLIENT_PORT),
        content: message,
    };
    frame.to_bytes()
}
