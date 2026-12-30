use std::net::Ipv4Addr;

use kiln_packet_headers::checksum;
use proptest::prelude::*;

use super::{Lease, MAX_FRAME_SIZE};

/// The lease of the tests.
const LEASE: Lease = Lease {
    address: Ipv4Addr::new(198, 18, 0, 2),
    prefix: 30,
    gateway: Ipv4Addr::new(198, 18, 0, 1),
};

/// The MAC address of the client.
const CARD: [u8; 6] = [2, 0, 0, 0, 0, 9];

/// The number of the exchange.
const EXCHANGE: [u8; 4] = [1, 2, 3, 4];

/// The size of the headers of Ethernet, IPv4 and UDP.
const HEADERS: usize = 14 + 20 + 8;

/// Returns a frame with a request of this kind, with these options after the kind.
fn request(kind: u8, options: &[&[u8]]) -> Vec<u8> {
    let mut message = vec![1, 1, 6, 0];
    message.extend(EXCHANGE);
    message.resize(28, 0);
    message.extend(CARD);
    message.resize(236, 0);
    message.extend([99, 130, 83, 99, 53, 1, kind]);
    message.extend(options.concat());
    message.push(255);
    let udp_size = u16::try_from(message.len() + 8).unwrap();
    let mut frame = [&[0xff; 6][..], &CARD, &[8, 0]].concat();
    frame.push(0x45);
    frame.push(0);
    frame.extend((udp_size + 20).to_be_bytes());
    frame.extend([0, 0, 0, 0, 64, 17, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255]);
    frame.extend([0, 68, 0, 67]);
    frame.extend(udp_size.to_be_bytes());
    frame.extend([0, 0]);
    frame.extend(message);
    frame
}

/// Returns the options of a response, up to the end marker.
fn options(response: &[u8]) -> &[u8] {
    let options = &response[HEADERS + 240..];
    let end = options.iter().rposition(|byte| *byte == 255).unwrap();
    &options[..end]
}

/// The option for the server.
const SERVER: [u8; 6] = [54, 4, 198, 18, 0, 1];

/// The options for the mask, the gateway and the name server.
const SETTINGS: [u8; 18] = [
    1, 4, 255, 255, 255, 252, 3, 4, 198, 18, 0, 1, 6, 4, 198, 18, 0, 1,
];

/// The option for the lease time.
const FOREVER: [u8; 6] = [51, 4, 255, 255, 255, 255];

#[test]
fn a_new_client_receives_an_offer_and_then_the_lease() {
    let offer = LEASE.response_to(&request(1, &[])).unwrap();
    assert!(Lease::is_candidate(&offer));
    assert_eq!(offer[26..34], [198, 18, 0, 1, 255, 255, 255, 255]);
    assert_eq!(offer[34..38], [0, 67, 0, 68]);
    let message = &offer[HEADERS..];
    assert_eq!(message.len(), 300);
    assert_eq!(message[..8], [2, 1, 6, 0, 1, 2, 3, 4]);
    assert_eq!(message[16..20], [198, 18, 0, 2]);
    assert_eq!(message[28..34], CARD);
    let settings = [&SERVER[..], &FOREVER, &SETTINGS].concat();
    assert_eq!(options(&offer), [&[53, 1, 2], &settings[..]].concat());

    let accepted = request(3, &[&[50, 4, 198, 18, 0, 2], &SERVER]);
    let lease = LEASE.response_to(&accepted).unwrap();
    assert_eq!(lease[HEADERS + 16..HEADERS + 20], [198, 18, 0, 2]);
    assert_eq!(options(&lease), [&[53, 1, 5], &settings[..]].concat());
}

#[test]
fn a_client_with_an_address_of_another_network_is_refused() {
    let refusal = LEASE.response_to(&request(3, &[&[50, 4, 10, 0, 0, 7]]));
    let refusal = refusal.unwrap();
    assert_eq!(refusal[HEADERS + 16..HEADERS + 20], [0; 4]);
    assert_eq!(options(&refusal), [&[53, 1, 6], &SERVER[..]].concat());
    // The address can also be in the field for the current address, which is zero here.
    let refusal = LEASE.response_to(&request(3, &[])).unwrap();
    assert_eq!(options(&refusal)[..3], [53, 1, 6]);
}

#[test]
fn a_client_with_a_static_address_receives_the_settings_only() {
    let mut inform = request(8, &[]);
    inform[HEADERS + 12..HEADERS + 16].copy_from_slice(&[198, 18, 0, 2]);
    let settings = LEASE.response_to(&inform).unwrap();
    assert_eq!(settings[HEADERS + 12..HEADERS + 16], [198, 18, 0, 2]);
    assert_eq!(settings[HEADERS + 16..HEADERS + 20], [0; 4]);
    let expected = [&[53, 1, 5], &SERVER[..], &SETTINGS].concat();
    assert_eq!(options(&settings), expected);
}

#[test]
fn other_messages_get_no_response() {
    // The client has chosen another server.
    let other = request(3, &[&[54, 4, 10, 0, 0, 1], &[50, 4, 198, 18, 0, 2]]);
    assert_eq!(LEASE.response_to(&other), None);
    // The client releases the lease.
    assert_eq!(LEASE.response_to(&request(7, &[])), None);
    let changed = |change: fn(&mut Vec<u8>)| {
        let mut frame = request(1, &[]);
        change(&mut frame);
        LEASE.response_to(&frame)
    };
    assert!(changed(|_| {}).is_some());
    assert_eq!(changed(|frame| frame[0] = 2), None, "one receiver");
    assert!(!Lease::is_candidate(&CARD));
    assert_eq!(changed(|frame| frame[13] = 6), None, "ARP");
    assert_eq!(changed(|frame| frame[20] = 0x20), None, "a fragment");
    assert_eq!(changed(|frame| frame[23] = 6), None, "TCP");
    assert_eq!(changed(|frame| frame[37] = 53), None, "another port");
    assert_eq!(changed(|frame| frame[HEADERS] = 2), None, "a reply");
    assert_eq!(changed(|frame| frame[HEADERS + 236] = 0), None, "BOOTP");
    assert_eq!(changed(|frame| frame.truncate(HEADERS + 242)), None);
}

#[test]
fn padding_after_the_message_and_between_options_is_skipped() {
    let mut padded = request(1, &[&[0, 0, 12, 1, b'a', 0]]);
    padded.extend([7; 20]);
    assert!(LEASE.response_to(&padded).is_some());
    // A single byte of padding does not hide the address after it.
    let padded = request(3, &[&[0], &[50, 4, 198, 18, 0, 2]]);
    let lease = LEASE.response_to(&padded).unwrap();
    assert_eq!(options(&lease)[..3], [53, 1, 5]);
}

#[test]
fn the_header_checksum_is_correct() {
    let offer = LEASE.response_to(&request(1, &[])).unwrap();
    // The sum over a header with its checksum is zero.
    assert_eq!(checksum(&[&offer[14..34]]), [0; 2]);
}

proptest! {
    #[test]
    fn no_frame_can_harm(
        kind in any::<u8>(),
        options in prop::collection::vec(any::<u8>(), 0..64),
        changes in prop::collection::vec((0..MAX_FRAME_SIZE, any::<u8>()), 0..4),
        size in 0..MAX_FRAME_SIZE,
    ) {
        let mut frame = request(kind, &[&options]);
        for (at, value) in changes {
            if let Some(byte) = frame.get_mut(at) {
                *byte = value;
            }
        }
        frame.truncate(size);
        if let Some(response) = LEASE.response_to(&frame) {
            prop_assert_eq!(response.len(), HEADERS + 300);
        }
    }
}
