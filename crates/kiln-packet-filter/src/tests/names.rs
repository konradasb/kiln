//! Tests of rules with domain names.

use std::time::Duration;

use super::*;
use crate::dns::tests::{SAME_NAME, encoded, question, record, response};

/// The port from which the guest sends its questions.
const PORT: u16 = 40_000;

/// The address of the guest.
const GUEST: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 2);

const HOUR: Duration = Duration::from_hours(1);

/// Returns a frame with a UDP datagram, with a virtio-net header.
fn datagram(from: (Ipv4Addr, u16), to: (Ipv4Addr, u16), content: &[u8]) -> Vec<u8> {
    let size = u16::try_from(content.len() + 8).unwrap();
    let ports = [from.1, to.1, size, 0].map(u16::to_be_bytes);
    let mut frame = frame(UDP, to.0, &[ports.as_flattened(), content].concat());
    frame[28..30].copy_from_slice(&(size + 20).to_be_bytes());
    frame[38..42].copy_from_slice(&from.0.octets());
    frame
}

/// Returns a frame with a question for the address of a name.
fn asking(name: &str) -> Vec<u8> {
    datagram((GUEST, PORT), (GATEWAY, 53), &question(name))
}

/// Returns a frame with the response of the name server.
fn answering(name: &str, addresses: &[(Ipv4Addr, u32)]) -> Vec<u8> {
    let records = addresses.iter();
    let records =
        records.map(|(address, seconds)| record(&SAME_NAME, 1, *seconds, &address.octets()));
    let content = response(name, &records.collect::<Vec<_>>());
    datagram((GATEWAY, 53), (GUEST, PORT), &content)
}

impl PacketFilter {
    /// Returns whether a complete frame is sent.
    fn sends(&self, frame: &[u8], now: Instant) -> bool {
        let rules = self.rules().unwrap();
        match rules.check(&frame[..frame.len().min(HEAD_SIZE)], now) {
            Verdict::Permitted => true,
            Verdict::Refused => false,
            Verdict::Question => {
                rules.permit_question(&frame[..frame.len().min(QUESTION_SIZE)], now)
            }
        }
    }

    /// Looks up a name that has this address. Returns whether the question is sent.
    fn look_up(&self, name: &str, address: Ipv4Addr, now: Instant) -> bool {
        let is_sent = self.sends(&asking(name), now);
        self.note_response(&answering(name, &[(address, 60)]), now);
        is_sent
    }
}

#[test]
fn a_name_permits_the_addresses_in_the_response() {
    let now = Instant::now();
    let filter = filter(&["tcp:github.com:443", "*.example.org"]);
    let connect = |port| filter.sends(&tcp(PUBLIC, port, SYN), now);
    assert!(!connect(443));
    assert!(!filter.begin_reception().awaits_response(now));
    assert!(filter.sends(&asking("GitHub.com"), now));
    assert!(filter.begin_reception().awaits_response(now));
    assert!(!connect(443));
    filter.note_response(&answering("github.com", &[(PUBLIC, 60)]), now);
    assert!(!filter.begin_reception().awaits_response(now));
    assert!(connect(443));
    assert!(!connect(80));
    assert!(!filter.sends(&udp(PUBLIC, 443), now));
    assert!(!filter.sends(&tcp(Ipv4Addr::new(1, 1, 1, 2), 443, SYN), now));

    // Another name can have the same address, and has its own ports.
    assert!(filter.look_up("www.example.org", PUBLIC, now));
    assert!(connect(80));
    let names = filter.resolved();
    let names: Vec<_> = names.iter().map(|resolved| &*resolved.name).collect();
    assert_eq!(names, ["github.com", "www.example.org"]);

    // The rules can change at any time.
    filter.allow_only(vec!["*.github.com".parse().unwrap()]);
    assert!(!connect(443));
    filter.allow_only(vec!["github.com".parse().unwrap()]);
    assert!(connect(443));
}

#[test]
fn a_question_for_another_name_is_denied() {
    let now = Instant::now();
    let filter = filter(&["*.github.com"]);
    for name in [
        "github.com",
        "evilgithub.com",
        "github.com.evil.example",
        "com",
        "secret.evil.example",
    ] {
        assert!(!filter.look_up(name, PUBLIC, now), "{name}");
        assert!(filter.has_denial());
        let denial = filter.take_denial().unwrap();
        // The cards, and the headers up to the name of the question.
        assert_eq!(denial[12..14], [8, 0]);
        assert_eq!(denial[26..34], [198, 18, 0, 1, 198, 18, 0, 2]);
        assert_eq!(denial[34..38], [0, 53, 0x9c, 0x40]);
        assert_eq!(usize::from(denial[17]), denial.len() - 14);
        assert_eq!(usize::from(denial[39]), denial.len() - 34);
        assert_eq!(denial[44..46], [0x81, 0x83]);
        assert!(!filter.has_denial());
    }
    assert_eq!(filter.take_denial(), None);
    assert_eq!(filter.resolved(), []);
    assert!(filter.look_up("a.b.github.com", PUBLIC, now));
    // The guest cannot use the name server in another way.
    assert!(!filter.sends(&tcp(GATEWAY, 53, SYN), now));
    assert!(!filter.sends(&udp(GATEWAY, 53), now));
    // Only the first denials wait for the guest.
    for _ in 0..100 {
        assert!(!filter.sends(&asking("evil.example"), now));
    }
    let denials = std::iter::from_fn(|| filter.take_denial());
    assert_eq!(denials.count(), 16);
}

#[test]
fn the_name_server_can_answer_all_questions_if_a_rule_permits_it() {
    let now = Instant::now();
    for rule in ["dns", "internet", "udp:198.18.0.1:53"] {
        let filter = filter(&[rule, "github.com"]);
        assert!(filter.look_up("evil.example", PUBLIC, now), "{rule}");
        assert_eq!(filter.resolved(), []);
        assert!(filter.look_up("github.com", PUBLIC, now));
        assert_eq!(filter.resolved().len(), 1);
        assert!(filter.sends(&udp(GATEWAY, 53), now));
    }
    // Without a name, no question is examined.
    let filter = filter(&["dns"]);
    let verdict = filter.rules().unwrap().check(&udp(GATEWAY, 53), now);
    assert_eq!(verdict, Verdict::Permitted);
}

#[test]
fn a_private_address_needs_a_rule_of_its_own() {
    let now = Instant::now();
    let filter = filter(&["db.example.org"]);
    for address in [[10, 1, 2, 3], [169, 254, 169, 254], [198, 18, 0, 6]] {
        let address = Ipv4Addr::from(address);
        assert!(filter.look_up("db.example.org", address, now));
        assert!(!filter.sends(&tcp(address, 443, SYN), now), "{address}");
    }
    assert_eq!(filter.resolved(), []);
}

#[test]
fn a_question_to_another_server_needs_a_rule_for_its_address() {
    let now = Instant::now();
    let content = question("github.com");
    let ask = |filter: &PacketFilter, to| filter.sends(&datagram((GUEST, PORT), to, &content), now);
    let names_only = filter(&["github.com"]);
    assert!(ask(&names_only, (GATEWAY, 53)));
    for to in [(PUBLIC, 53), (HOST, 53), (GATEWAY, 54)] {
        assert!(!ask(&names_only, to), "{to:?}");
    }
    // The guest receives no denial, because the filter is not that server.
    assert!(!names_only.has_denial());
    assert!(ask(
        &filter(&["github.com", "udp:1.1.1.1:53"]),
        (PUBLIC, 53)
    ));
}

#[test]
fn a_repeated_lookup_replaces_no_other_address() {
    let now = Instant::now();
    let filter = filter(&["*.example.org"]);
    let address = |index| Ipv4Addr::from_bits(PUBLIC.to_bits() + index);
    for index in 0..1024 {
        let now = now + Duration::from_millis(index.into());
        assert!(filter.look_up("a.example.org", address(index), now));
    }
    let resolved = filter.resolved();
    assert_eq!(resolved.len(), 1024);
    let later = now + Duration::from_mins(1);
    assert!(filter.look_up("a.example.org", address(1023), later));
    assert_eq!(filter.resolved(), resolved);
}

#[test]
fn only_the_response_to_an_open_question_permits_an_address() {
    let now = Instant::now();
    let filter = filter(&["github.com"]);
    let answer = answering("github.com", &[(PUBLIC, 60)]);
    let is_noted = |frame: &[u8], now| {
        filter.note_response(frame, now);
        !filter.resolved().is_empty()
    };
    assert!(!is_noted(&answer, now));
    assert!(filter.sends(&asking("github.com"), now));
    let content = &answer[54..];
    // Another server, another port of it, and another port of the guest.
    assert!(!is_noted(
        &datagram((HOST, 53), (GUEST, PORT), content),
        now
    ));
    assert!(!is_noted(
        &datagram((GATEWAY, 54), (GUEST, PORT), content),
        now
    ));
    assert!(!is_noted(
        &datagram((GATEWAY, 53), (GUEST, 1), content),
        now
    ));
    // A fragment, and several datagrams in one frame.
    let changed = |index: usize, value: u8| {
        let mut frame = answer.clone();
        frame[index] = value;
        frame
    };
    assert!(!is_noted(&changed(32, 0x20), now));
    assert!(!is_noted(&changed(1, 5), now));
    // Another type of frame, and a datagram that is smaller than its packet.
    assert!(!is_noted(&changed(24, 0x86), now));
    assert!(!is_noted(&changed(51, answer[51] - 1), now));
    // An open question is forgotten after a while.
    let later = now + Duration::from_secs(31);
    assert!(!filter.begin_reception().awaits_response(later));
    assert!(!is_noted(&answer, later));
    assert!(filter.sends(&asking("github.com"), later));
    // Ethernet frames can have padding.
    assert!(is_noted(&[answer, vec![0; 9]].concat(), later));
}

#[test]
fn an_unused_address_expires() {
    let now = Instant::now();
    let filter = filter(&["*.example.org"]);
    let [short, long, longest] = [1, 2, 3].map(|last| Ipv4Addr::new(1, 1, 1, last));
    assert!(filter.sends(&asking("www.example.org"), now));
    let addresses = [(short, 60), (long, 7200), (longest, 1_000_000)];
    filter.note_response(&answering("www.example.org", &addresses), now);
    let is_open = |address, after| filter.sends(&tcp(address, 443, ACK), now + after);
    // Each packet extends the time.
    for minutes in [50, 100, 150] {
        assert!(is_open(short, Duration::from_mins(minutes)));
    }
    assert!(!is_open(long, Duration::from_mins(150)));
    assert!(!is_open(short, Duration::from_mins(220)));
    assert!(is_open(longest, HOUR * 23));
    assert!(!is_open(longest, HOUR * 25));
}

#[test]
fn a_reboot_ends_the_validity_of_all_addresses() {
    let now = Instant::now();
    let filter = filter(&["*.example.org"]);
    assert!(filter.look_up("a.example.org", PUBLIC, now));
    // The response arrives after the reboot.
    assert!(filter.sends(&asking("b.example.org"), now));
    filter.begin_pause(now);
    filter.forget_lookups();
    filter.note_response(&answering("b.example.org", &[(PUBLIC, 60)]), now);
    filter.end_pause(now);
    assert!(!filter.sends(&tcp(PUBLIC, 443, ACK), now));
    // The next guest looks up the name itself.
    assert!(filter.look_up("a.example.org", PUBLIC, now));
    assert!(filter.sends(&tcp(PUBLIC, 443, ACK), now));
}

#[test]
fn a_pause_does_not_end_the_validity_of_an_address() {
    let now = Instant::now();
    let filter = filter(&["*.example.org"]);
    let other = Ipv4Addr::new(1, 1, 1, 2);
    assert!(filter.look_up("a.example.org", PUBLIC, now));
    assert!(filter.look_up("b.example.org", other, now + HOUR * 2));
    // At the start of the pause, only one address is valid.
    filter.begin_pause(now + HOUR * 2);
    let resolved = filter.resolved();
    let expected = ResolvedAddress {
        address: other,
        name: "b.example.org".to_owned(),
    };
    assert_eq!(resolved, [expected]);
    filter.end_pause(now + HOUR * 100);
    assert!(filter.sends(&tcp(other, 443, ACK), now + HOUR * 100));
    assert!(!filter.sends(&tcp(PUBLIC, 443, ACK), now + HOUR * 100));

    // A restored VM can stay paused too.
    let restored = super::filter(&["b.example.org"]);
    restored.restore(resolved, now);
    restored.end_pause(now + HOUR * 100);
    assert!(restored.sends(&tcp(other, 443, ACK), now + HOUR * 100));
}

#[test]
fn a_pause_does_not_permit_an_expired_address() {
    let now = Instant::now();
    let filter = filter(&["*.example.org"]);
    assert!(filter.look_up("a.example.org", PUBLIC, now));
    assert!(filter.sends(&tcp(PUBLIC, 443, ACK), now));
    // The guest sends nothing else before the pause.
    filter.begin_pause(now + HOUR * 2);
    assert_eq!(filter.resolved(), []);
    filter.end_pause(now + HOUR * 2);
    assert!(!filter.sends(&tcp(PUBLIC, 443, ACK), now + HOUR * 2));
}

#[test]
fn a_restore_ignores_addresses_beyond_the_limit() {
    let addresses = (0..1025).map(|index| ResolvedAddress {
        address: Ipv4Addr::from_bits(PUBLIC.to_bits() + index),
        name: "a.example.org".to_owned(),
    });
    let addresses: Vec<_> = addresses.collect();
    let filter = filter(&["*.example.org"]);
    filter.restore(addresses.clone(), Instant::now());
    assert_eq!(filter.resolved(), addresses[..1024]);
}

#[test]
fn a_guest_cannot_create_state_without_bound() {
    let now = Instant::now();
    let filter = filter(&["*.example.org"]);
    for index in 0..1500_u32 {
        let address = Ipv4Addr::from_bits(PUBLIC.to_bits() + index);
        let now = now + Duration::from_millis(index.into());
        assert!(filter.look_up(&format!("n{index}.example.org"), address, now));
    }
    let resolved = filter.resolved();
    assert_eq!(resolved.len(), 1024);
    // The newest address replaces the oldest.
    let last = Ipv4Addr::from_bits(PUBLIC.to_bits() + 1499);
    assert!(filter.sends(&tcp(last, 443, SYN), now));
    assert!(!filter.sends(&tcp(PUBLIC, 443, SYN), now));

    // Without responses, the oldest question is forgotten.
    for port in 1..=100 {
        let question = question("a.example.org");
        assert!(filter.sends(&datagram((GUEST, port), (GATEWAY, 53), &question), now));
    }
    let before = access(&filter.lookups).resolved().len();
    let answer = |port| {
        let new = Ipv4Addr::new(9, 9, 9, 9);
        let answer = answering("a.example.org", &[(new, 60)]);
        let answer = datagram((GATEWAY, 53), (GUEST, port), &answer[54..]);
        filter.note_response(&answer, now);
        filter.sends(&tcp(new, 443, SYN), now)
    };
    assert!(!answer(36));
    assert!(answer(37));
    assert_eq!(filter.resolved().len(), before);
}

#[test]
fn a_question_that_the_filter_cannot_read_is_not_sent() {
    let now = Instant::now();
    let filter = filter(&["github.com"]);
    let frame = asking("github.com");
    assert!(filter.sends(&frame, now));
    let changed = |index: usize, value: u8| {
        let mut frame = frame.clone();
        frame[index] = value;
        filter.sends(&frame, now)
    };
    // Segmentation offload, the first fragment, and sizes that differ from each other.
    assert!(!changed(1, 5));
    assert!(!changed(32, 0x20));
    assert!(!changed(29, frame[29] - 1));
    assert!(!changed(51, frame[51] - 1));
    // The name server never receives them, and the guest receives no answer.
    assert!(!filter.has_denial());
}

#[test]
fn a_question_that_is_too_long_is_not_sent() {
    let now = Instant::now();
    let filter = filter(&["github.com"]);
    let long = [question("github.com"), vec![0; 600]].concat();
    assert!(!filter.sends(&datagram((GUEST, PORT), (GATEWAY, 53), &long), now));
    let alias = record(&encoded("github.com"), 5, 60, &encoded("a.example"));
    let extended = [question("github.com"), alias].concat();
    assert!(filter.sends(&datagram((GUEST, PORT), (GATEWAY, 53), &extended), now));
}

proptest! {
    /// Arbitrary questions and responses never permit an address of another name.
    #[test]
    fn only_permitted_names_have_addresses(
        name in "[a-c]{1,2}(\\.[a-c]{1,2}){0,2}",
        rest in prop::collection::vec(any::<u8>(), 0..200),
    ) {
        let now = Instant::now();
        let filter = filter(&["a.b", "*.c"]);
        let is_permitted = name == "a.b" || name.rsplit_once('.').is_some_and(|(_, end)| end == "c");
        prop_assert_eq!(filter.look_up(&name, PUBLIC, now), is_permitted);
        prop_assert_eq!(filter.sends(&tcp(PUBLIC, 443, SYN), now), is_permitted);
        let content = [response(&name, &[]), rest].concat();
        filter.note_response(&datagram((GATEWAY, 53), (GUEST, PORT), &content), now);
        let _ = filter.sends(&datagram((GUEST, PORT), (GATEWAY, 53), &content), now);
    }
}
