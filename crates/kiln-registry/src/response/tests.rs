//! Tests of the responses.

use proptest::prelude::*;

use super::*;

/// A source that returns a few bytes at a time.
struct Slow<'bytes>(&'bytes [u8], usize);

impl Read for Slow<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let length = bytes.len().min(self.1);
        self.0.read(&mut bytes[..length])
    }
}

/// Reads a response whose bytes arrive in pieces. Returns also the bytes after it, if the connection
/// can be used again.
fn read(content: &str, piece: usize) -> io::Result<(u16, String, Option<String>)> {
    let source = BufReader::new(Slow(content.as_bytes(), piece));
    let mut response = Response::read(source)?;
    let mut body = String::new();
    response.read_to_string(&mut body)?;
    let status = response.status;
    let rest = response.into_connection().map(|mut connection| {
        let mut rest = String::new();
        connection.read_to_string(&mut rest).unwrap();
        rest
    });
    Ok((status, body, rest))
}

/// Reads a valid response, for several sizes of pieces.
fn body(content: &str) -> (u16, String, Option<String>) {
    let expected = read(content, usize::MAX).unwrap();
    for piece in 1..10 {
        assert_eq!(read(content, piece).unwrap(), expected, "{piece}");
    }
    expected
}

/// Returns the kind of the error for an invalid response.
fn error(content: &str) -> ErrorKind {
    read(content, usize::MAX).unwrap_err().kind()
}

#[test]
fn a_length_ends_the_body() {
    let found = body("HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nbodyrest");
    assert_eq!(found, (200, "body".into(), Some("rest".into())));
    let found = body("HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\nrest");
    assert_eq!(found, (404, String::new(), Some("rest".into())));
    let found = body("HTTP/1.1 204 No Content\r\n\r\nrest");
    assert_eq!(found, (204, String::new(), Some("rest".into())));
}

#[test]
fn chunks_are_joined() {
    let found = body(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\n\r\n\
         3;name=value\r\nbod\r\nA\r\ny012345678\r\n0\r\nTrailer: a\r\n\r\nrest",
    );
    assert_eq!(found, (200, "body012345678".into(), Some("rest".into())));
}

#[test]
fn a_body_without_a_size_ends_with_the_connection() {
    let found = body("HTTP/1.1 200 OK\r\n\r\nbody");
    assert_eq!(found, (200, "body".into(), None));
}

#[test]
fn a_server_can_close_the_connection_after_the_response() {
    let found = body("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 1\r\n\r\na");
    assert_eq!(found, (200, "a".into(), None));
    let found = body("HTTP/1.0 200 OK\r\nContent-Length: 1\r\n\r\na");
    assert_eq!(found, (200, "a".into(), None));
}

#[test]
fn interim_responses_are_skipped() {
    let found = body("HTTP/1.1 103 Early Hints\r\nLink: a\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n");
    assert_eq!(found.0, 204);
    let endless = "HTTP/1.1 100 Continue\r\n\r\n".repeat(100);
    assert_eq!(error(&endless), ErrorKind::InvalidData);
}

#[test]
fn an_early_end_is_an_error() {
    let start = "HTTP/1.1 200 OK\r\n";
    let incomplete = [
        String::new(),
        start.to_owned(),
        format!("{start}Content-Length: 5\r\n\r\nbody"),
        format!("{start}Transfer-Encoding: chunked\r\n\r\n5\r\nbody"),
        format!("{start}Transfer-Encoding: chunked\r\n\r\n4\r\nbody\r\n"),
        format!("{start}Transfer-Encoding: chunked\r\n\r\n0\r\n"),
    ];
    for content in incomplete {
        assert_eq!(error(&content), ErrorKind::UnexpectedEof, "{content}");
    }
}

#[test]
fn an_invalid_response_is_refused() {
    let headers = [
        "Content-Length: -1",
        "Content-Length: +1",
        "Content-Length: 1\r\nContent-Length: 2",
        "Content-Length: 18446744073709551616",
        "Content-Length: 1\r\nTransfer-Encoding: chunked",
        "Transfer-Encoding: gzip",
        "Transfer-Encoding: gzip, chunked",
        " a: b",
    ];
    for header in headers {
        let content = format!("HTTP/1.1 200 OK\r\n{header}\r\n\r\nbody");
        assert_eq!(error(&content), ErrorKind::InvalidData, "{header}");
    }
    let chunks = ["", "x", "-1", "+1", "0x1", "11111111111111111"];
    for size in chunks {
        let content =
            format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{size}\r\na\r\n");
        assert_eq!(error(&content), ErrorKind::InvalidData, "{size}");
    }
    assert_eq!(error("SSH-2.0-OpenSSH_9.9\r\n\r\n"), ErrorKind::InvalidData);
}

#[test]
fn the_head_has_a_limit() {
    let long = format!(
        "HTTP/1.1 200 OK\r\na: {}\r\n\r\n",
        "b".repeat(MAX_HEAD_SIZE)
    );
    assert_eq!(error(&long), ErrorKind::InvalidData);
    let many = format!(
        "HTTP/1.1 200 OK\r\n{}\r\n",
        "a: b\r\n".repeat(MAX_HEADERS + 1)
    );
    assert_eq!(error(&many), ErrorKind::InvalidData);
    let line = "1".repeat(MAX_CHUNK_LINE);
    let chunk = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{line}\r\n");
    assert_eq!(error(&chunk), ErrorKind::InvalidData);
}

proptest! {
    #[test]
    fn any_bytes_end(bytes: Vec<u8>, is_response: bool) {
        let start: &[u8] = if is_response { b"HTTP/1.1 200 OK\r\n" } else { b"" };
        let bytes = [start, &bytes].concat();
        if let Ok(mut response) = Response::read(BufReader::new(&bytes[..])) {
            let _ = io::copy(&mut response, &mut io::sink());
        }
    }
}
