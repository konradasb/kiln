//! Tests of the headers, and guest frames for other tests.

use kiln_packet_headers::ether_type::{ARP, IPV4};
use kiln_packet_headers::protocol::TCP;
use proptest::prelude::*;

use super::*;

/// The IP address of the guest.
pub(crate) const GUEST: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 2);

/// The MAC address of the guest.
const CARD: HardwareAddress = [2, 0, 0, 0, 0, 9];

/// The MAC address of the router.
const ROUTER: HardwareAddress = [2, 0, 0, 0, 0, 1];

/// Returns a frame with a segment from the guest.
pub(crate) fn guest_frame(ports: (u16, u16), segment: &Segment<'_>) -> Vec<u8> {
    // The frame is that of the service with source and destination swapped.
    let peer = Peer {
        card: ROUTER,
        own_card: CARD,
        address: ADDRESS,
        port: ports.1,
        own_port: ports.0,
    };
    let mut frame = peer.frame(segment);
    frame[26..30].copy_from_slice(&GUEST.octets());
    frame
}

/// Parses a frame of the service, with all checks of a guest.
pub(crate) fn read_answer(frame: &[u8]) -> (u16, Segment<'_>) {
    assert_eq!(frame[..14], [&CARD[..], &ROUTER, &IPV4].concat());
    let (ip, message) = frame[14..].split_at(20);
    assert_eq!(
        ip[2..4],
        u16::try_from(frame.len() - 14).unwrap().to_be_bytes()
    );
    assert_eq!(ip[8], 1, "the packet could leave the guest");
    assert_eq!(ip[12..], [ADDRESS.octets(), GUEST.octets()].concat());
    assert_eq!(checksum(&[ip]), [0, 0]);
    let size = u16::try_from(message.len()).unwrap().to_be_bytes();
    assert_eq!(checksum(&[&ip[12..], &[0, TCP], &size, message]), [0, 0]);
    let port = u16::from_be_bytes([message[2], message[3]]);
    (port, Segment::parse(message).unwrap())
}

fn first_segment() -> Segment<'static> {
    Segment {
        sequence: 7,
        acknowledgment: 0,
        flags: flags::SYN,
        window: 1000,
        max_segment_size: Some(1300),
        payload: b"odd",
    }
}

#[test]
fn a_segment_is_read_as_it_was_written() {
    let frame = guest_frame((1234, 80), &first_segment());
    assert!(is_for_service(&frame[..42]));
    let Some(Incoming::Segment(peer, segment)) = Incoming::parse(&frame) else {
        panic!("this is a segment");
    };
    assert_eq!(segment, first_segment());
    assert_eq!((peer.port, peer.own_port, peer.address), (1234, 80, GUEST));
    let answer = peer.frame(&segment);
    assert_eq!(read_answer(&answer), (1234, first_segment()));
}

#[test]
fn frames_for_others_are_not_touched() {
    let mut frame = guest_frame((1234, 80), &first_segment());
    frame[33] = 253;
    assert!(!is_for_service(&frame));
    assert_eq!(Incoming::parse(&frame), None);
    frame[33] = 254;
    frame[12] = 0x86;
    assert!(!is_for_service(&frame));
    assert!(!is_for_service(&frame[..13]));
}

/// Returns an ARP request of the guest for the MAC address of the service.
pub(crate) fn guest_question() -> Vec<u8> {
    let mut question = [&[0xff; 6][..], &CARD, &ARP, &[0, 1, 8, 0, 6, 4, 0, 1]].concat();
    question.extend(CARD);
    question.extend(GUEST.octets());
    question.extend([0; 6]);
    question.extend(ADDRESS.octets());
    question
}

#[test]
fn a_guest_learns_the_address_of_the_card() {
    let mut question = guest_question();
    assert!(is_for_service(&question));
    let expected = Incoming::Question {
        card: CARD,
        address: GUEST,
    };
    assert_eq!(Incoming::parse(&question), Some(expected));
    let answer = tell_card(CARD, GUEST);
    assert_eq!(answer.len(), question.len());
    assert_eq!(answer[21], 2);
    // An ARP reply gets no response.
    question[21] = 2;
    assert_eq!(Incoming::parse(&question), None);
}

#[test]
fn what_cannot_be_a_segment_is_dropped() {
    let whole = guest_frame((1234, 80), &first_segment());
    let changes: [(usize, u8); 6] = [
        // IPv4 options, another protocol, and a fragment.
        (14, 0x46),
        (23, 17),
        (21, 1),
        // A size beyond the end of the frame, and invalid header sizes.
        (16, 9),
        (46, 0xf0),
        (46, 0x40),
    ];
    for (at, value) in changes {
        let mut frame = whole.clone();
        frame[at] = value;
        assert_eq!(Incoming::parse(&frame), None, "{at}");
    }
}

#[test]
fn a_size_is_found_among_options() {
    let find = max_segment_size;
    assert_eq!(find(&[1, 3, 3, 7, 2, 4, 5, 0xb4]), Some(1460));
    // The option before it has no value.
    assert_eq!(find(&[4, 2, 2, 4, 5, 0xb4]), Some(1460));
    assert_eq!(find(&[0, 2, 4, 5, 0xb4]), None);
    // Options with a size of zero, or beyond the end of the header.
    for wrong in [
        &[3, 0, 2, 4, 1, 1][..],
        &[3, 1],
        &[3],
        &[3, 200],
        &[2, 4, 1],
    ] {
        assert_eq!(find(wrong), None, "{wrong:?}");
    }
}

proptest! {
    #[test]
    fn no_frame_can_harm(mut frame in prop::collection::vec(any::<u8>(), 0..200), arp: bool) {
        for (at, bytes) in [
            (12, if arp { ARP } else { IPV4 }.to_vec()),
            (14, vec![0x45]),
            (23, vec![TCP]),
            (if arp { 38 } else { 30 }, ADDRESS.octets().to_vec()),
        ] {
            if let Some(place) = frame.get_mut(at..at + bytes.len()) {
                place.copy_from_slice(&bytes);
            }
        }
        if let Some(Incoming::Segment(peer, segment)) = Incoming::parse(&frame) {
            prop_assert!(segment.payload.len() <= frame.len());
            peer.frame(&segment.refusal());
        }
    }
}
