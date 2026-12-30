//! Tests with known packets.

use std::net::{Ipv4Addr, SocketAddrV4};

use super::*;

const SERVER: Ipv4Addr = Ipv4Addr::new(192, 168, 0, 1);

const CLIENT: Ipv4Addr = Ipv4Addr::new(192, 168, 0, 199);

/// Returns a frame from the server to the client.
fn udp_frame(content: &[u8]) -> Option<Vec<u8>> {
    let frame = UdpFrame {
        sender_card: [2, 0, 0, 0, 0, 1],
        receiver_card: [2, 0, 0, 0, 0, 2],
        sender: SocketAddrV4::new(SERVER, 53),
        receiver: SocketAddrV4::new(CLIENT, 0x1234),
        content,
    };
    frame.to_bytes()
}

#[test]
fn the_checksum_of_the_example_in_rfc_1071_is_correct() {
    let example = [0x00, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7];
    assert_eq!(checksum(&[&example]), (!0xddf2_u16).to_be_bytes());
    assert_eq!(checksum(&[&example[..2], &example[2..]]), [0x22, 0x0d]);
}

#[test]
fn a_part_of_odd_size_is_padded_with_zero() {
    assert_eq!(checksum(&[&[1, 2], &[3]]), checksum(&[&[1, 2, 3, 0]]));
}

#[test]
fn the_largest_packet_does_not_overflow_the_sum() {
    assert_eq!(checksum(&[&vec![0xff; 65_536]]), [0; 2]);
}

#[test]
fn an_ipv4_header_has_the_expected_bytes() {
    let header = Ipv4Header {
        packet_size: 115,
        fragmentation: Fragmentation::Forbidden,
        hop_limit: 64,
        protocol: protocol::UDP,
        sender: SERVER,
        receiver: CLIENT,
    };
    let expected = [
        0x45, 0, 0, 0x73, 0, 0, 0x40, 0, 0x40, 0x11, 0xb8, 0x61, 192, 168, 0, 1, 192, 168, 0, 199,
    ];
    assert_eq!(header.to_bytes(), expected);
    let large = Ipv4Header {
        packet_size: 0x1234,
        ..header
    };
    assert_eq!(large.to_bytes()[2..4], [0x12, 0x34]);
}

#[test]
fn a_udp_frame_has_the_expected_bytes() {
    let frame = udp_frame(b"abc").unwrap();
    assert_eq!(frame[..14], [2, 0, 0, 0, 0, 2, 2, 0, 0, 0, 0, 1, 8, 0]);
    let ip = &frame[14..34];
    assert_eq!(ip[..10], [0x45, 0, 0, 31, 0, 0, 0, 0, 64, 17]);
    assert_eq!(checksum(&[ip]), [0; 2]);
    assert_eq!(ip[12..], [192, 168, 0, 1, 192, 168, 0, 199]);
    assert_eq!(frame[34..42], [0, 53, 0x12, 0x34, 0, 11, 0, 0]);
    assert_eq!(frame[42..], *b"abc");
}

#[test]
fn a_datagram_must_fit_into_a_packet() {
    let largest = 65_535 - IPV4_SIZE - UDP_SIZE;
    assert!(udp_frame(&vec![0; largest]).is_some());
    assert!(udp_frame(&vec![0; largest + 1]).is_none());
}
