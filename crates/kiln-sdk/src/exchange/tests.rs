//! Tests of response parsing, also with invalid responses.

use proptest::prelude::*;

use super::*;

const ANSWER: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: a\r\ncontent-length: 5\r\n\r\nhello";

/// Returns the error message for a response.
fn error_message(bytes: &[u8]) -> String {
    parse(bytes).unwrap_err().to_string()
}

#[test]
fn a_response_can_arrive_in_pieces() {
    for length in 0..ANSWER.len() {
        assert_eq!(parse(&ANSWER[..length]).unwrap(), None);
    }
    let answer = parse(ANSWER).unwrap().unwrap();
    assert_eq!((answer.status, &answer.body[..]), (200, &b"hello"[..]));
}

#[test]
fn a_response_without_a_body_needs_no_length() {
    let answer = parse(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap().unwrap();
    assert_eq!((answer.status, answer.body.len()), (204, 0));
}

#[test]
fn invalid_responses_are_refused() {
    assert!(error_message(b"SSH-2.0-OpenSSH_10.0\r\n").contains("not an HTTP response"));
    for length in ["", "-1", "five", "99999999999999999999999999"] {
        let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
        assert!(error_message(answer.as_bytes()).contains("`Content-Length`"));
    }
    for length in [MAX_RESPONSE_SIZE, usize::MAX] {
        let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
        assert!(error_message(answer.as_bytes()).contains("exceeds"));
    }
    let endless = [
        &b"HTTP/1.1 200 OK\r\nA: "[..],
        &vec![b'a'; MAX_RESPONSE_SIZE],
    ]
    .concat();
    assert!(error_message(&endless).contains("exceeds"));
}

proptest! {
    #[test]
    fn arbitrary_bytes_do_not_panic(
        before in 0..ANSWER.len(),
        bytes in proptest::collection::vec(any::<u8>(), 0..64),
    ) {
        let _ = parse(&[&ANSWER[..before], &bytes].concat());
    }
}
