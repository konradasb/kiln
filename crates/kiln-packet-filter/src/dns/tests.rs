//! Tests with normal and malicious messages.

use proptest::prelude::*;

use super::*;

/// The number of the messages.
const ID: u16 = 0x1234;

/// Returns the encoding of a name.
pub(crate) fn encoded(name: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    for label in name.split('.') {
        bytes.push(u8::try_from(label.len()).unwrap());
        bytes.extend(label.as_bytes());
    }
    bytes.push(0);
    bytes
}

/// Returns a message with this number of answers, and with a question for the address of a name.
fn message(flags: u16, answers: u16, name: &str) -> Vec<u8> {
    let header = [ID, flags, 1, answers, 0, 0].map(u16::to_be_bytes);
    let end = [0, 1, 0, 1];
    [header.as_flattened(), &encoded(name), &end].concat()
}

/// Returns a question for the address of a name.
pub(crate) fn question(name: &str) -> Vec<u8> {
    message(RECURSION_DESIRED, 0, name)
}

/// Returns a record.
pub(crate) fn record(owner: &[u8], kind: u16, seconds: u32, content: &[u8]) -> Vec<u8> {
    let size = u16::try_from(content.len()).unwrap();
    let mut record = owner.to_vec();
    record.extend(kind.to_be_bytes());
    record.extend(INTERNET_CLASS.to_be_bytes());
    record.extend(seconds.to_be_bytes());
    record.extend(size.to_be_bytes());
    record.extend(content);
    record
}

/// Returns the response to [`question`] with these records.
pub(crate) fn response(name: &str, records: &[Vec<u8>]) -> Vec<u8> {
    let count = u16::try_from(records.len()).unwrap();
    [message(0x8180, count, name), records.concat()].concat()
}

/// The name in the question, as a pointer.
pub(crate) const SAME_NAME: [u8; 2] = [0xc0, 12];

/// Returns the addresses in a response, without their validity.
fn addresses(name: &str, message: &[u8]) -> Option<Vec<[u8; 4]>> {
    let asked = Question::parse(&question(name)).unwrap();
    let addresses = asked.addresses(message)?;
    Some(
        addresses
            .iter()
            .map(|(address, _)| address.octets())
            .collect(),
    )
}

#[test]
fn a_question_has_a_name() {
    let asked = Question::parse(&question("GitHub.com")).unwrap();
    assert_eq!((asked.id, asked.name.as_str()), (ID, "github.com"));
    // A response, another operation, a second question, and a message that ends early.
    let changed = |index: usize, value: u8| {
        let mut message = question("github.com");
        message[index] = value;
        Question::parse(&message)
    };
    assert_eq!(changed(2, 0x81), None);
    assert_eq!(changed(2, 0x28), None);
    assert_eq!(changed(5, 2), None);
    assert_eq!(changed(7, 1), None);
    let whole = question("github.com");
    for size in 0..whole.len() {
        assert_eq!(Question::parse(&whole[..size]), None, "{size}");
    }
}

#[test]
fn a_dot_within_a_label_does_not_separate_labels() {
    let name = DomainName::from_labels(&[b"evil.github", b"com"]);
    assert_eq!(name.as_str(), "evil?github.com");
    let name = DomainName::from_labels(&[b"a\0\xff b", b"com"]);
    assert_eq!(name.as_str(), "a???b.com");
}

#[test]
fn a_response_has_addresses() {
    let records = [
        record(&SAME_NAME, ADDRESS, 60, &[1, 2, 3, 4]),
        record(&encoded("GITHUB.com"), ADDRESS, 1 << 31, &[1, 2, 3, 5]),
        // An address of another name, an IPv6 address, and an address of the wrong size.
        record(&encoded("other.com"), ADDRESS, 60, &[6, 6, 6, 6]),
        record(&SAME_NAME, 28, 60, &[6; 16]),
        record(&SAME_NAME, ADDRESS, 60, &[6; 5]),
    ];
    let message = response("github.com", &records);
    let asked = Question::parse(&question("github.com")).unwrap();
    let expected = [
        (Ipv4Addr::new(1, 2, 3, 4), Duration::from_mins(1)),
        (Ipv4Addr::new(1, 2, 3, 5), Duration::ZERO),
    ];
    assert_eq!(asked.addresses(&message).unwrap(), expected);
    // The response to another question.
    assert_eq!(addresses("gitlab.com", &message), None);
    let mut other = message.clone();
    other[1] ^= 1;
    assert_eq!(addresses("github.com", &other), None);
    // A question is not a response.
    assert_eq!(addresses("github.com", &question("github.com")), None);
    // An error.
    let mut error = message.clone();
    error[3] |= 2;
    assert_eq!(addresses("github.com", &error), Some(Vec::new()));
    // A truncated message.
    let start = &message[..message.len() - 40];
    assert_eq!(addresses("github.com", start).unwrap()[0], [1, 2, 3, 4]);
}

#[test]
fn the_number_of_addresses_is_limited() {
    let records = vec![record(&SAME_NAME, ADDRESS, 60, &[1, 1, 1, 1]); MAX_ADDRESSES + 1];
    let message = response("github.com", &records);
    let addresses = addresses("github.com", &message).unwrap();
    assert_eq!(addresses.len(), MAX_ADDRESSES);
}

#[test]
fn an_alias_has_the_addresses_of_its_target() {
    let records = [
        record(&SAME_NAME, ALIAS, 60, &encoded("cdn.example")),
        record(&encoded("cdn.example"), ALIAS, 60, &encoded("edge.example")),
        record(&encoded("edge.example"), ADDRESS, 60, &[1, 2, 3, 4]),
        record(&encoded("evil.example"), ADDRESS, 60, &[6, 6, 6, 6]),
    ];
    let message = response("github.com", &records);
    assert_eq!(addresses("github.com", &message), Some(vec![[1, 2, 3, 4]]));

    // The number of aliases is limited.
    let name = |index: usize| encoded(&format!("n{index}.example"));
    let mut records = vec![record(&SAME_NAME, ALIAS, 60, &name(0))];
    records.extend((0..40).map(|index| record(&name(index), ALIAS, 60, &name(index + 1))));
    records.extend((0..40).map(|index| record(&name(index), ADDRESS, 60, &[1, 1, 1, 1])));
    let message = response("github.com", &records);
    assert_eq!(
        addresses("github.com", &message).unwrap().len(),
        MAX_ALIASES
    );
}

#[test]
fn a_pointer_refers_only_to_an_earlier_name() {
    let of_owner = |owner: &[u8]| {
        let message = response("a.com", &[record(owner, ADDRESS, 60, &[1, 2, 3, 4])]);
        addresses("a.com", &message).unwrap().len()
    };
    assert_eq!(of_owner(&SAME_NAME), 1);
    // The record begins at byte 23. The pointers refer to themselves, to the header, to a later
    // byte and beyond the message.
    for pointer in [[0xc0, 23], [0xc0, 2], [0xc0, 24], [0xff, 0xff]] {
        assert_eq!(of_owner(&pointer), 0, "{pointer:?}");
    }
    // The label types 0x40 and 0x80 do not exist.
    assert_eq!(of_owner(&[0x41, 0]), 0);
    // `com` is at byte 14 of the message.
    assert_eq!(of_owner(&[1, b'a', 0xc0, 14]), 1);
}

#[test]
fn a_name_has_at_most_127_labels() {
    let name = |count: usize| vec!["a"; count].join(".");
    assert!(Question::parse(&question(&name(127))).is_some());
    assert_eq!(Question::parse(&question(&name(128))), None);
}

#[test]
fn a_denial_repeats_the_question() {
    let mut asked = question("evil.example");
    let end = asked.len();
    // An additional record, which many resolvers add.
    asked[11] = 1;
    asked.extend(record(&[0], 41, 0, &[]));
    // The flag "checking disabled", which the denial does not repeat.
    asked[3] |= 0x10;
    let denial = Question::denial(&asked).unwrap();
    assert_eq!(denial[..4], [0x12, 0x34, 0x81, 0x83]);
    assert_eq!(denial[4..12], [0, 1, 0, 0, 0, 0, 0, 0]);
    assert_eq!(denial[12..], asked[12..end]);
    let question = Question::parse(&asked).unwrap();
    assert_eq!(question.addresses(&denial), Some(Vec::new()));
}

proptest! {
    /// No message causes a panic or an endless loop.
    #[test]
    fn any_message_is_parsed(
        start in 0..3_usize,
        rest in prop::collection::vec(any::<u8>(), 0..600),
    ) {
        let asked = Question::parse(&question("a.com")).unwrap();
        let mut message = response("a.com", &[]);
        // Many answers follow.
        message[6] = 0xff;
        message.truncate([0, 12, message.len()][start]);
        message.extend(rest);
        let _ = Question::parse(&message);
        let _ = Question::denial(&message);
        if let Some(addresses) = asked.addresses(&message) {
            prop_assert!(addresses.len() <= MAX_ADDRESSES);
        }
    }
}
