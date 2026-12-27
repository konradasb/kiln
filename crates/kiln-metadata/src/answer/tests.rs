//! Tests of HTTP requests and responses.

use serde_json::json;

use super::*;

/// A client with its tokens.
struct Client {
    metadata: Value,
    tokens: Tokens,
    now: Instant,
}

impl Client {
    fn new() -> Self {
        Self {
            metadata: json!({ "hostname": "web", "tags": { "a": 1 } }),
            tokens: Tokens::default(),
            now: Instant::now(),
        }
    }

    /// Returns the response, which starts with the status.
    fn ask(&mut self, line: &str, headers: &[&str]) -> String {
        let request = format!("{line} HTTP/1.1\r\n{}\r\n\r\n", headers.join("\r\n"));
        let request = request.replace("\r\n\r\n\r\n", "\r\n\r\n");
        let answer = answer(
            request.as_bytes(),
            &self.metadata,
            &mut self.tokens,
            self.now,
        );
        let answer = String::from_utf8(answer.unwrap()).unwrap();
        answer.strip_prefix("HTTP/1.1 ").unwrap().to_owned()
    }

    fn token(&mut self) -> String {
        let headers = ["X-aws-ec2-metadata-token-ttl-seconds: 60"];
        let answer = self.ask("PUT /latest/api/token", &headers);
        assert!(answer.starts_with("200 OK"), "{answer}");
        // The AWS SDK for Go requires this header.
        assert!(answer.contains(headers[0]), "{answer}");
        answer.split_once("\r\n\r\n").unwrap().1.to_owned()
    }
}

#[test]
fn a_guest_with_a_token_reads_values() {
    let mut client = Client::new();
    let token = format!("x-metadata-token: {}", client.token());
    let answer = client.ask("GET /hostname?x=y", &[&token]);
    let expected = "200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 3\r\n\
                    Connection: close\r\n\r\nweb";
    assert_eq!(answer, expected);
    let json = ["Accept: text/html, application/json;q=0.9", &token];
    assert!(
        client
            .ask("GET /", &json)
            .ends_with(r#"{"hostname":"web","tags":{"a":1}}"#)
    );
    assert!(
        client
            .ask("GET /", &[&token])
            .ends_with("\r\n\r\nhostname\ntags/")
    );
    assert!(client.ask("GET /x", &[&token]).starts_with("404 "));
    assert!(client.ask("PUT /hostname", &[&token]).starts_with("404 "));
    let answer = client.ask("DELETE /hostname", &[&token]);
    assert!(answer.starts_with("405 ") && answer.contains("\r\nAllow: GET, PUT\r\n"));
    client.now += Duration::from_secs(60);
    assert!(client.ask("GET /hostname", &[&token]).starts_with("401 "));
}

#[test]
fn reads_require_a_token() {
    let mut client = Client::new();
    client.token();
    assert!(client.ask("GET /hostname", &[]).starts_with("401 "));
    let wrong = format!("X-metadata-token: {:032x}", 7);
    assert!(client.ask("GET /hostname", &[&wrong]).starts_with("401 "));
    // The error does not reveal which values exist.
    assert!(client.ask("GET /nothing", &[]).starts_with("401 "));
}

#[test]
fn a_token_must_be_asked_for_in_the_right_way() {
    let mut client = Client::new();
    let mut ask = |headers: &[&str]| client.ask("PUT /latest/api/token", headers);
    for seconds in ["0", "21601", "-1", "x", ""] {
        let header = format!("X-metadata-token-ttl-seconds: {seconds}");
        assert!(ask(&[&header]).starts_with("400 "), "{seconds}");
    }
    assert!(ask(&[]).starts_with("400 "));
    let longest = "X-metadata-token-ttl-seconds: 21600";
    assert!(ask(&[longest]).starts_with("200 "));
    for header in ["X-Forwarded-For: 10.0.0.1", "x-forwarded-for: 10.0.0.1"] {
        assert!(ask(&[longest, header]).starts_with("403 "), "{header}");
    }
}

#[test]
fn a_request_that_is_not_whole_or_never_will_be() {
    let mut client = Client::new();
    let mut read = |request: &[u8]| {
        let answer = answer(request, &client.metadata, &mut client.tokens, client.now)?;
        Some(String::from_utf8(answer).unwrap())
    };
    assert_eq!(read(b""), None);
    assert_eq!(read(b"GET / HTTP/1.1\r\nHost: x\r\n"), None);
    assert!(read(b"\x16\x03\x01").unwrap().starts_with("HTTP/1.1 400 "));
    let mut long = b"GET / HTTP/1.1\r\nHost: ".to_vec();
    long.resize(MAX_REQUEST_SIZE - 1, b'x');
    assert_eq!(read(&long), None);
    long.push(b'x');
    assert!(read(&long).unwrap().starts_with("HTTP/1.1 431 "));
    let many = format!(
        "GET / HTTP/1.1\r\n{}\r\n",
        "A: b\r\n".repeat(MAX_HEADERS + 1)
    );
    assert!(read(many.as_bytes()).unwrap().starts_with("HTTP/1.1 431 "));
}
