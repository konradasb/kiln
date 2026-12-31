//! Tests of response parsing, also with invalid responses.

use proptest::prelude::*;

use super::*;

const ANSWER: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: a\r\ncontent-length: 5\r\n\r\nhello";

/// Reads a response that arrives in pieces of up to `piece_size` bytes.
fn read(mut bytes: &[u8], piece_size: usize) -> Result<Response, Error> {
    let (head, start) = read_head(&mut bytes, piece_size)?;
    read_body(head, start.chain(bytes))
}

/// Returns the error message for a response.
fn error_message(bytes: &[u8]) -> String {
    read(bytes, 4096).unwrap_err().to_string()
}

#[test]
fn a_response_can_arrive_in_pieces() {
    for length in 0..ANSWER.len() {
        let error = read(&ANSWER[..length], 4096).unwrap_err();
        assert!(matches!(error, Error::Interrupted(_)), "{length}: {error}");
    }
    for piece_size in 1..=ANSWER.len() {
        let answer = read(ANSWER, piece_size).unwrap();
        assert_eq!((answer.status, &answer.body[..]), (200, &b"hello"[..]));
    }
}

#[test]
fn a_response_without_a_body_needs_no_length() {
    let answer = read(b"HTTP/1.1 204 No Content\r\n\r\n", 4096).unwrap();
    assert_eq!((answer.status, answer.body.len()), (204, 0));
}

#[test]
fn a_body_can_consist_of_chunks() {
    let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    let body = "3\r\nhel\r\n02;a=b\r\nlo\r\n0\r\nExpires: 0\r\n\r\n";
    let answer = format!("{head}{body}");
    for piece_size in [1, 7, 4096] {
        let answer = read(answer.as_bytes(), piece_size).unwrap();
        assert_eq!(answer.body, b"hello");
    }
    for length in 0..answer.len() {
        let error = read(&answer.as_bytes()[..length], 4096).unwrap_err();
        assert!(matches!(error, Error::Interrupted(_)), "{length}: {error}");
    }
    let long_line = "0".repeat(5000);
    for (body, reason) in [
        ("x\r\n", "invalid size"),
        ("+1\r\na\r\n", "invalid size"),
        ("\r\n", "invalid size"),
        ("10000000000000000\r\n", "invalid size"),
        ("1\r\nab\r\n", "longer than its size"),
        (&long_line, "too long"),
        (
            &format!("0\r\n{}", "a: b\r\n".repeat(100)),
            "too many headers",
        ),
    ] {
        let message = error_message(format!("{head}{body}").as_bytes());
        assert!(message.contains(reason), "{message}");
    }
    let size = MAX_RESPONSE_SIZE + 1;
    let body = "a".repeat(size.try_into().unwrap());
    let message = error_message(format!("{head}{size:x}\r\n{body}\r\n0\r\n\r\n").as_bytes());
    assert!(message.contains("exceeds"), "{message}");
}

#[test]
fn a_stream_ends_with_its_length_or_the_connection() {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n";
    for (rest, content) in [
        ("\r\nabc", "abc"),
        ("Content-Length: 2\r\n\r\nabc", "ab"),
        (
            "Transfer-Encoding: Chunked\r\n\r\n1\r\na\r\n0\r\n\r\nb",
            "a",
        ),
    ] {
        let answer = format!("{head}{rest}");
        let mut source = answer.as_bytes();
        let (head, start) = read_head(&mut source, 1).unwrap();
        assert!(head.content == Content::Stream && start.is_empty());
        let mut body = String::new();
        let mut stream = Body::new(source, head.framing);
        stream.read_to_string(&mut body).unwrap();
        assert_eq!(body, content);
    }
}

#[test]
fn interim_responses_are_skipped() {
    let interim = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: </a>\r\n\r\n";
    let answer = [&interim[..], ANSWER].concat();
    for piece_size in [1, 7, 4096] {
        assert_eq!(
            read(&answer, piece_size).unwrap(),
            read(ANSWER, 4096).unwrap()
        );
    }
    let endless = interim.repeat(MAX_HEAD_SIZE / interim.len() + 1);
    assert!(error_message(&endless).contains("the size of the headers exceeds"));
}

#[test]
fn invalid_responses_are_refused() {
    assert!(error_message(b"SSH-2.0-OpenSSH_10.0\r\n").contains("not an HTTP response"));
    for length in ["", "-1", "five", "99999999999999999999999999"] {
        let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
        assert!(error_message(answer.as_bytes()).contains("`Content-Length`"));
    }
    let unknown = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n";
    assert!(error_message(unknown).contains("`Transfer-Encoding`"));
    for length in [MAX_RESPONSE_SIZE + 1, u64::MAX] {
        let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
        assert!(error_message(answer.as_bytes()).contains("exceeds"));
    }
    let endless = [&b"HTTP/1.1 200 OK\r\nA: "[..], &vec![b'a'; MAX_HEAD_SIZE]].concat();
    assert!(error_message(&endless).contains("exceeds"));
}

proptest! {
    #[test]
    fn arbitrary_bytes_do_not_panic(
        before in 0..ANSWER.len(),
        bytes in proptest::collection::vec(any::<u8>(), 0..64),
    ) {
        let _ = read(&[&ANSWER[..before], &bytes].concat(), 4096);
    }

    #[test]
    fn arbitrary_chunks_do_not_panic(chunks in proptest::collection::vec(any::<u8>(), 0..64)) {
        let head = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
        let _ = read(&[&head[..], &chunks].concat(), 4096);
    }
}
