//! Tests of encoding and parsing, without a kernel.

use super::*;

/// Returns an encoded result for the request with this sequence number.
fn result(number: u32, code: i32) -> Vec<u8> {
    let message = Message {
        kind: RESULT,
        flags: 0,
        content: code.to_ne_bytes().to_vec(),
    };
    message.to_bytes(0, number)
}

#[test]
fn attributes_are_found_by_their_kind() {
    let inner = Attributes::default().with(1, b"abcde").with_text(2, "x");
    let address = Ipv4Addr::new(10, 1, 2, 3);
    let outer = Attributes::default()
        .with_nested(7, &inner)
        .with_address(8, address);
    let nested = attribute(&outer.0, 7).unwrap();
    assert_eq!(nested, inner.0);
    assert_eq!(attribute(nested, 1).unwrap(), b"abcde");
    assert_eq!(attribute(nested, 2).unwrap(), b"x\0");
    assert_eq!(attribute(&outer.0, 8).unwrap(), address.octets());
    assert_eq!(attribute(&outer.0, 9), None);
}

#[test]
fn attributes_that_are_cut_off_or_empty_are_none() {
    let bytes = Attributes::default().with(1, b"abcd").with(2, b"efgh").0;
    for size in 0..bytes.len() {
        assert_eq!(attribute(&bytes[..size], 2), None, "{size}");
    }
    // An attribute with a length of zero must not cause an endless loop.
    assert_eq!(attribute(&[0; 8], 2), None);
}

#[test]
fn answers_come_one_after_the_other() {
    let bytes = [result(1, 0), result(2, -1)].concat();
    let (first, rest) = Answer::split_from(&bytes).unwrap();
    assert_eq!(first.number, 1);
    assert!(first.result().unwrap().is_ok());
    let (second, rest) = Answer::split_from(rest).unwrap();
    let error = second.result().unwrap().unwrap_err();
    assert_eq!((second.number, error.raw_os_error()), (2, Some(1)));
    assert_eq!(rest, [0_u8; 0]);
    for size in 0..HEADER_SIZE + 4 {
        assert_eq!(Answer::split_from(&bytes[..size]), None, "{size}");
    }
}
