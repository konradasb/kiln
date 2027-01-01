//! Tests of the request parser and the response encoder.

use proptest::prelude::*;

use super::*;

const BODY: &[u8] = b"POST /v1/vms HTTP/1.1\r\nHost: kiln\r\ncontent-length: 4\r\n\r\nabcdGET";

fn whole(bytes: &[u8]) -> (Request, usize) {
    match parse(bytes).unwrap() {
        Parsed::Request { request, length } => (request, length),
        other => panic!("{other:?}"),
    }
}

fn code(bytes: &[u8]) -> String {
    parse(bytes).unwrap_err().code
}

#[test]
fn a_request_ends_with_its_body() {
    let (request, length) = whole(BODY);
    assert_eq!(
        (request.method.as_str(), request.target.as_str()),
        ("POST", "/v1/vms")
    );
    assert_eq!(request.body, b"abcd");
    assert_eq!(request.persistence, Persistence::KeepAlive);
    assert_eq!(&BODY[length..], b"GET");
    for end in 0..length {
        assert_eq!(parse(&BODY[..end]), Ok(Parsed::Beginning), "{end}");
    }
}

#[test]
fn persistence_follows_version_and_header() {
    for head in [
        "GET / HTTP/1.1\r\nConnection: close\r\n\r\n",
        "GET / HTTP/1.1\r\nconnection: TE, Close\r\n\r\n",
        "GET / HTTP/1.0\r\n\r\n",
    ] {
        assert_eq!(
            whole(head.as_bytes()).0.persistence,
            Persistence::Close,
            "{head}"
        );
    }
}

#[test]
fn an_expected_continue_is_detected() {
    let head = b"POST / HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\n";
    assert_eq!(parse(head), Ok(Parsed::AwaitsContinue));
    let begun = [head, &b"a"[..]].concat();
    assert_eq!(parse(&begun), Ok(Parsed::Beginning));
    assert_eq!(whole(&[head, &b"ab"[..]].concat()).0.body, b"ab");
}

#[test]
fn unsupported_http_is_refused() {
    for request in [
        "GET /\r\n\r\n",
        "\0",
        "GET / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
        "GET / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n",
        "GET / HTTP/1.1\r\nContent-Length: +1\r\n\r\n",
        "GET / HTTP/1.1\r\nContent-Length:\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: a\r\n b\r\n\r\n",
    ] {
        assert_eq!(code(request.as_bytes()), "KILN-E0701", "{request:?}");
    }
    assert_eq!(code(b"GET /\xff HTTP/1.1\r\n\r\n"), "KILN-E0701");
}

#[test]
fn oversized_requests_are_refused_early() {
    let long = "a".repeat(MAX_HEAD_SIZE);
    let many = "A: b\r\n".repeat(MAX_HEADERS + 1);
    for request in [
        format!("GET /{long}"),
        format!("GET /{long} HTTP/1.1\r\n\r\n"),
        format!("GET / HTTP/1.1\r\n{many}\r\n"),
        format!(
            "GET / HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_SIZE + 1
        ),
        format!(
            "GET / HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            "9".repeat(30)
        ),
    ] {
        assert_eq!(code(request.as_bytes()), "KILN-E0704", "{request:.60}");
    }
}

#[test]
fn a_request_can_reach_all_limits() {
    let headers = "A: b\r\n".repeat(MAX_HEADERS - 2);
    let head = format!("PUT / HTTP/1.1\r\nContent-Length: {MAX_BODY_SIZE}\r\n{headers}C: ");
    let rest = "c".repeat(MAX_HEAD_SIZE - head.len() - 4);
    let body = "b".repeat(MAX_BODY_SIZE);
    let request = format!("{head}{rest}\r\n\r\n{body}");
    let (parsed, length) = whole(request.as_bytes());
    assert_eq!(length, MAX_REQUEST_SIZE);
    assert!(parsed.body == body.as_bytes());
}

#[test]
fn a_response_has_a_content_length() {
    let answer = Response::json(200, &"é").with_header("Allow", "GET");
    let expected = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAllow: GET\r\n\
                    Content-Length: 4\r\nConnection: close\r\n\r\n\"é\"";
    assert_eq!(answer.to_bytes(Persistence::Close), expected.as_bytes());
    let nothing = Response::empty(204).to_bytes(Persistence::KeepAlive);
    assert_eq!(nothing, b"HTTP/1.1 204 No Content\r\n\r\n");
}

#[test]
fn every_error_has_the_reason_phrase_of_its_status() {
    for code in ErrorCode::ALL {
        let answer = Response::problem(&Problem::new(*code, ""));
        let bytes = answer.to_bytes(Persistence::Close);
        let is_internal = bytes.starts_with(b"HTTP/1.1 500 Internal Server Error\r\n");
        assert_eq!(is_internal, answer.status() == 500, "{code}");
    }
}

proptest! {
    #[test]
    fn arbitrary_bytes_do_not_panic(bytes in prop::collection::vec(any::<u8>(), 0..400)) {
        let _ = parse(&bytes);
    }

    #[test]
    fn a_modified_request_does_not_panic(position in 0..BODY.len(), byte: u8) {
        let mut bytes = BODY.to_vec();
        bytes[position] = byte;
        if let Ok(Parsed::Request { length, .. }) = parse(&bytes) {
            prop_assert!(length <= bytes.len());
        }
    }
}
