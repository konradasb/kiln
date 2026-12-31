//! Tests with normal and malicious guest frames.

mod names;

use proptest::prelude::*;

use super::*;

const HOST: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 6);
const GATEWAY: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 1);
const PRIVATE: Ipv4Addr = Ipv4Addr::new(10, 1, 2, 3);
const PUBLIC: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);

const TCP: u8 = 6;
const UDP: u8 = 17;
const ICMP: u8 = 1;
const SYN: u8 = 2;
const ACK: u8 = 16;

fn filter(allowed: &[&str]) -> PacketFilter {
    let surroundings = Surroundings {
        host: HOST,
        name_server: GATEWAY,
    };
    let allowed = allowed.iter().map(|text| text.parse().unwrap());
    PacketFilter::new(surroundings, allowed.collect())
}

/// Returns the start of a frame with an IPv4 packet of this protocol.
fn frame(protocol: u8, receiver: Ipv4Addr, message: &[u8]) -> Vec<u8> {
    let mut frame = vec![0; 12];
    frame.extend([2; 12]);
    frame.extend([8, 0]);
    let [a, b, c, d] = receiver.octets();
    frame.extend([0x45, 0, 0, 40, 0, 0, 0x40, 0, 64, protocol, 0, 0]);
    frame.extend([198, 18, 0, 2, a, b, c, d]);
    frame.extend(message);
    frame
}

fn tcp(receiver: Ipv4Addr, port: u16, flags: u8) -> Vec<u8> {
    let [high, low] = port.to_be_bytes();
    let message = [200, 0, high, low, 0, 0, 0, 0, 0, 0, 0, 0, 0x50, flags];
    frame(TCP, receiver, &message)
}

fn udp(receiver: Ipv4Addr, port: u16) -> Vec<u8> {
    let [high, low] = port.to_be_bytes();
    frame(UDP, receiver, &[200, 0, high, low, 0, 8, 0, 0])
}

/// Returns whether each frame is permitted.
fn permitted<const COUNT: usize>(allowed: &[&str], frames: [Vec<u8>; COUNT]) -> [bool; COUNT] {
    let filter = filter(allowed);
    let rules = filter.rules().unwrap();
    frames.map(|frame| rules.check(&frame, Instant::now()) == Verdict::Permitted)
}

#[test]
fn a_guest_that_may_reach_nothing_still_answers_the_host() {
    let echo = |receiver, kind| frame(ICMP, receiver, &[kind, 0, 0, 0, 0, 0, 0, 0]);
    let answers = [
        tcp(HOST, 40000, SYN | ACK),
        tcp(HOST, 40000, ACK),
        echo(HOST, 0),
    ];
    assert_eq!(permitted(&[], answers), [true; 3]);
    let others = [
        tcp(HOST, 22, SYN),
        // The congestion flags do not change the type of the segment.
        tcp(HOST, 22, SYN | 0xc0),
        tcp(PUBLIC, 443, ACK),
        tcp(PUBLIC, 443, SYN | ACK),
        udp(HOST, 53),
        udp(GATEWAY, 53),
        echo(HOST, 8),
        echo(PUBLIC, 0),
    ];
    assert_eq!(permitted(&[], others), [false; 8]);
}

#[test]
fn the_internet_is_what_is_not_private() {
    let frames = [
        tcp(PUBLIC, 443, SYN),
        udp(PUBLIC, 443),
        frame(ICMP, PUBLIC, &[8, 0, 0, 0]),
        udp(GATEWAY, 53),
        tcp(GATEWAY, 53, SYN),
    ];
    assert_eq!(permitted(&["internet"], frames), [true; 5]);
    let others = ["10.1.2.3", "169.254.169.254", "192.168.1.1", "172.31.0.1"];
    let more = ["127.0.0.1", "198.19.0.5", "224.0.0.251", "255.255.255.255"];
    let azure = ["168.63.129.16"];
    for address in others.into_iter().chain(more).chain(azure) {
        let to = address.parse().unwrap();
        assert_eq!(
            permitted(&["internet"], [udp(to, 53)]),
            [false],
            "{address}"
        );
    }
    assert_eq!(permitted(&["internet"], [udp(GATEWAY, 54)]), [false]);
    for address in ["9.255.255.255", "11.0.0.0", "172.15.0.1", "172.32.0.1"] {
        assert!(internet::has(address.parse().unwrap()), "{address}");
    }
}

#[test]
fn a_rule_covers_its_addresses_ports_and_protocol() {
    let frames = || {
        [
            tcp(PRIVATE, 443, SYN),
            udp(PRIVATE, 443),
            tcp(PRIVATE, 444, SYN),
            frame(ICMP, PRIVATE, &[8, 0, 0, 0]),
            tcp(Ipv4Addr::new(10, 1, 2, 4), 443, ACK),
        ]
    };
    for (rule, expected) in [
        ("10.0.0.0/8", [true; 5]),
        ("0.0.0.0/0", [true; 5]),
        ("10.1.2.3", [true, true, true, true, false]),
        ("10.1.2.3:443", [true, true, false, false, false]),
        ("tcp:10.1.2.3:443", [true, false, false, false, false]),
        ("tcp:10.1.2.0/24", [true, false, true, false, true]),
        ("udp:10.1.2.0/24:1-443", [false, true, false, false, false]),
        ("dns", [false; 5]),
    ] {
        assert_eq!(permitted(&[rule], frames()), expected, "{rule}");
    }
    let both = ["udp:10.1.2.3:443", "10.1.2.4"];
    let expected = [false, true, false, false, true];
    assert_eq!(permitted(&both, frames()), expected);
}

#[test]
fn later_fragments_match_only_rules_without_ports() {
    let fragment = |protocol: u8| {
        let mut frame = frame(protocol, PRIVATE, &[0; 20]);
        frame[33] = 1;
        frame
    };
    for (rule, expected) in [
        ("10.0.0.0/8", [true; 3]),
        ("udp:10.0.0.0/8", [true, false, false]),
        ("tcp:10.0.0.0/8", [false, true, false]),
        ("10.0.0.0/8:1-65535", [false; 3]),
        ("udp:10.0.0.0/8:1-65535", [false; 3]),
    ] {
        let frames = [UDP, TCP, ICMP].map(fragment);
        assert_eq!(permitted(&[rule], frames), expected, "{rule}");
    }
}

#[test]
fn what_could_mislead_the_host_does_not_leave() {
    let allowed = ["10.1.2.3:443", "internet"];
    let good = tcp(PRIVATE, 443, SYN);
    let changed = |change: fn(&mut Vec<u8>)| {
        let mut frame = good.clone();
        change(&mut frame);
        permitted(&allowed, [frame]) == [true]
    };
    assert!(changed(|_| {}));
    // IPv6, a VLAN tag, IPv4 options, and an invalid IP version.
    assert!(!changed(
        |frame| frame[24..26].copy_from_slice(&[0x86, 0xdd])
    ));
    assert!(!changed(|frame| frame[24..26].copy_from_slice(&[0x81, 0])));
    assert!(!changed(|frame| frame[26] = 0x46));
    assert!(!changed(|frame| frame[26] = 0x65));
    // Fragments other than the first contain no ports.
    assert!(!changed(|frame| frame[33] = 1));
    assert!(changed(|frame| frame[32] = 0x20));
    // An incomplete header.
    assert!(!changed(|frame| frame.truncate(HEAD_SIZE - 1)));
    assert!(!changed(|frame| frame.truncate(12)));
    assert!(!changed(Vec::clear));
}

#[test]
fn a_checksum_cannot_overwrite_what_was_looked_at() {
    let with_checksum = |mut frame: Vec<u8>, start: u16, offset: u16| {
        frame[0] = 1;
        frame[6..8].copy_from_slice(&start.to_le_bytes());
        frame[8..10].copy_from_slice(&offset.to_le_bytes());
        permitted(&["10.0.0.0/8:443", "1.0.0.0/8"], [frame]) == [true]
    };
    assert!(with_checksum(tcp(PRIVATE, 443, SYN), 34, 16));
    assert!(with_checksum(udp(PRIVATE, 443), 34, 6));
    // The destination address, the destination port, and the offset for a different protocol.
    assert!(!with_checksum(tcp(PRIVATE, 443, SYN), 14, 16));
    assert!(!with_checksum(tcp(PRIVATE, 443, SYN), 34, 2));
    assert!(!with_checksum(udp(PRIVATE, 443), 34, 16));
    assert!(!with_checksum(frame(ICMP, PUBLIC, &[8, 0, 0, 0]), 34, 2));
    let mut question = vec![0; 12 + 14 + 28];
    question[24..26].copy_from_slice(&[8, 6]);
    assert_eq!(permitted(&[], [question.clone()]), [true]);
    assert!(!with_checksum(question, 0, 38));
}

#[test]
fn rules_change_at_once() {
    let filter = filter(&["dns", "everything"]);
    assert!(filter.rules().is_none());
    filter.allow_only(Vec::new());
    let check = || {
        filter
            .rules()
            .unwrap()
            .check(&udp(PUBLIC, 53), Instant::now())
    };
    assert_eq!(check(), Verdict::Refused);
    filter.allow_only(vec![Destination::Internet]);
    assert_eq!(check(), Verdict::Permitted);
}

#[test]
fn a_destination_is_written_in_one_way() {
    for text in [
        "everything",
        "internet",
        "dns",
        "10.0.0.0/8",
        "0.0.0.0/0",
        "10.0.0.5:443",
        "udp:10.0.0.0/24:1-65535",
        "tcp:10.0.0.5",
        "github.com",
        "*.github.com",
        "*.internal",
        "tcp:github.com:443",
        "udp:*.x_y.a-b.example:1-9",
    ] {
        let destination: Destination = text.parse().unwrap();
        assert_eq!(destination.to_string(), text);
    }
    assert_eq!(
        "10.0.0.5/32:80-80"
            .parse::<Destination>()
            .unwrap()
            .to_string(),
        "10.0.0.5:80"
    );
}

#[test]
fn what_is_no_destination_is_explained() {
    for text in [
        "",
        "Internet",
        "localhost",
        "github",
        "*",
        "*github.com",
        "github.*.com",
        ".github.com",
        "github..com",
        "github.com.",
        "github.com/24",
        "https://github.com",
        "b\u{fc}cher.example",
        "github.com:0",
        "10.0.0.0/33",
        "10.0.0.0/+8",
        "10.0.0.0/",
        "10.0.0",
        "10.0.0.1:",
        "10.0.0.1:0",
        "10.0.0.1:9-8",
        "10.0.0.1:65536",
        "icmp:10.0.0.1",
        "tcp:",
        "tcp:internet",
        "::1",
        "::/0",
    ] {
        let error = text.parse::<Destination>().unwrap_err();
        assert_eq!(error, InvalidDestination::Unknown(text.to_owned()));
    }
    let error = "tcp:10.0.0.5/8:1".parse::<Destination>().unwrap_err();
    let expected = "`10.0.0.5/8` is not a network address: write `10.0.0.0/8`";
    assert_eq!(error.to_string(), expected);
}

#[test]
fn a_name_is_written_in_lower_case() {
    let destination: Destination = "GitHub.COM:443".parse().unwrap();
    assert_eq!(destination.to_string(), "github.com:443");
}

#[test]
fn the_length_of_a_name_is_limited() {
    let long_label = format!("{}.example", "a".repeat(63));
    let long_name = format!("{}example", "a.".repeat(123));
    for longest in [long_label, long_name] {
        longest.parse::<Destination>().unwrap();
        format!("a{longest}").parse::<Destination>().unwrap_err();
    }
}

proptest! {
    /// With one rule, only frames to its address and port are permitted, and replies to the host.
    #[test]
    fn nothing_leaves_but_what_a_rule_covers(
        mut head in prop::collection::vec(any::<u8>(), 0..=HEAD_SIZE),
        is_plausible: bool,
    ) {
        if is_plausible && head.len() > 26 {
            head[24..=26].copy_from_slice(&[8, 0, 0x45]);
        }
        let filter = filter(&["tcp:10.1.2.3:443"]);
        let verdict = filter.rules().unwrap().check(&head, Instant::now());
        if verdict == Verdict::Permitted && head[24..26] == [8, 0] {
            prop_assert_eq!(head[35], TCP);
            let is_allowed = head[42..46] == [10, 1, 2, 3] && head[48..50] == [1, 187];
            let is_answer = head[42..46] == HOST.octets() && head[59] & (SYN | ACK) != SYN;
            prop_assert!(is_allowed || is_answer);
        }
    }
}
