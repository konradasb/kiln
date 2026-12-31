//! A single HTTP/1.1 request and its response.
//!
//! The VM process may be compromised by its guest, so the client parses responses as untrusted
//! input.

mod body;

use std::collections::VecDeque;
use std::io::{ErrorKind, Read};
use std::os::fd::BorrowedFd;
use std::time::Duration;

use kiln_api::{DUMP_CONTENT_TYPE, STREAM_CONTENT_TYPE};

use crate::Error;
use crate::endpoint::{Connection, Endpoint};
use crate::timed_stream::{Limits, deadline_after, is_closed_by_peer};
pub(crate) use body::{Body, Framing};

/// Maximum size of the headers of a response in bytes.
const MAX_HEAD_SIZE: usize = 64 << 10;

/// Maximum size of the body of a response in bytes.
const MAX_RESPONSE_SIZE: u64 = 16 << 20;

/// Maximum time between the cancellation of an operation and its outcome. A migration waits up to
/// 10 s for the destination.
const OUTCOME_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum number of response headers.
const MAX_HEADERS: usize = 64;

/// A request.
#[derive(Debug)]
pub(crate) struct Request<'a> {
    /// The method, such as `GET`.
    pub(crate) method: &'static str,
    /// The path.
    pub(crate) path: &'a str,
    /// Additional headers, each terminated by CRLF.
    pub(crate) headers: &'a str,
    /// The body, possibly empty.
    pub(crate) body: &'a [u8],
    /// Open files to send with the request.
    pub(crate) files: &'a [BorrowedFd<'a>],
    /// The expected content of the response.
    pub(crate) expected: Content,
}

/// The content of a response.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Content {
    /// A document, or nothing.
    Document,
    /// Events, a snapshot or a crash dump.
    Stream,
    /// Data of another protocol, to which the connection has switched.
    OtherProtocol,
}

/// Header that announces the end of the connection after this request.
pub(crate) const CLOSE: &str = "Connection: close\r\n";

/// A response.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Response {
    /// The status code.
    pub(crate) status: u16,
    /// The body.
    pub(crate) body: Vec<u8>,
}

/// The head of a response.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Head {
    /// The status code.
    status: u16,
    /// How to find the end of the body.
    framing: Framing,
    /// The kind of the body.
    content: Content,
}

/// Sends a request over a new connection, and returns the response.
///
/// Connecting takes a few microseconds. A persistent connection could be closed by the server
/// between two requests, and the client could not know whether to repeat the second.
pub(crate) fn exchange(
    endpoint: &Endpoint,
    limits: Limits,
    request: &Request<'_>,
) -> Result<Response, Error> {
    receive(send(endpoint, limits, request)?, request)
}

/// Like [`exchange`], for a request that can be too late to cancel.
///
/// If the limits end the wait for the response, this function ends its sending direction. The
/// server then cancels the operation if possible, and otherwise completes it. It responds in both
/// cases. `was_cancelled` returns whether a response is that to a successful cancellation. Without
/// a response, `unknown_outcome` returns the error for the end of the wait.
pub(crate) fn exchange_to_outcome(
    endpoint: &Endpoint,
    limits: Limits,
    request: &Request<'_>,
    was_cancelled: impl Fn(&Response) -> bool,
    unknown_outcome: impl Fn(&Error) -> Error,
) -> Result<Response, Error> {
    let connection = send(endpoint, limits, request)?;
    let Err(end) = connection.wait_for_response() else {
        return receive(connection, request);
    };
    // An earlier version of Kiln ignores the end of the sending direction. The end of the
    // connection then cancels the operation.
    match outcome_of_cancelled(connection, request) {
        Ok(response) if was_cancelled(&response) => Err(end),
        Ok(response) => Ok(response),
        Err(_) => Err(unknown_outcome(&end)),
    }
}

/// Ends the sending direction of a connection, and returns the response.
fn outcome_of_cancelled(
    mut connection: Connection,
    request: &Request<'_>,
) -> Result<Response, Error> {
    connection.finish_sending(Limits::until(deadline_after(OUTCOME_TIMEOUT)))?;
    receive(connection, request)
}

/// Receives the response to a request.
fn receive(mut connection: Connection, request: &Request<'_>) -> Result<Response, Error> {
    let (head, start) = read_head(&mut connection, 16 << 10)?;
    head.check(request.expected)?;
    read_body(head, start.chain(connection))
}

/// Sends a request whose response is a stream or a switch to another protocol. Returns the body,
/// which is still on the connection, or the response if it is an ordinary one.
pub(crate) fn open_stream(
    endpoint: &Endpoint,
    limits: Limits,
    request: &Request<'_>,
) -> Result<Result<Body<Connection>, Response>, Error> {
    let mut connection = send(endpoint, limits, request)?;
    // Reads single bytes, because the data after the headers belongs to the caller.
    let (head, _) = read_head(&mut connection, 1)?;
    head.check(request.expected)?;
    if head.content == request.expected {
        return Ok(Ok(Body::new(connection, head.framing)));
    }
    read_body(head, connection).map(Err)
}

/// Sends a request over a new connection.
fn send(endpoint: &Endpoint, limits: Limits, request: &Request<'_>) -> Result<Connection, Error> {
    let mut connection = endpoint.connect(limits)?;
    match connection.send(&request.to_bytes(endpoint), request.files) {
        // The server refuses a request that is too large before it has read all of it. The response
        // with the reason can still be read. Without a response, the read fails.
        Err(Error::Interrupted(error)) if is_closed_by_peer(&error) => Ok(connection),
        sent => sent.map(|()| connection),
    }
}

/// Reads the head of a response in pieces of `piece_size` bytes. Returns also the bytes after it.
/// Interim responses, which a proxy can send before, are skipped.
fn read_head(source: &mut impl Read, piece_size: usize) -> Result<(Head, VecDeque<u8>), Error> {
    let mut received = Vec::new();
    let mut piece = vec![0; piece_size];
    let mut skipped = 0_usize;
    loop {
        let count = source.read(&mut piece).map_err(Error::of_connection)?;
        let Some(new) = piece.get(..count).filter(|new| !new.is_empty()) else {
            return Err(Error::Interrupted(ErrorKind::UnexpectedEof.into()));
        };
        received.extend_from_slice(new);
        while let Some((head, length)) = parse(&received)? {
            if !is_interim(head.status) {
                let mut rest = VecDeque::from(received);
                rest.drain(..length);
                return Ok((head, rest));
            }
            received.drain(..length);
            skipped = skipped.saturating_add(length);
            if skipped > MAX_HEAD_SIZE {
                return Err(headers_too_long());
            }
        }
    }
}

/// Reads the body of an ordinary response.
fn read_body(head: Head, source: impl Read) -> Result<Response, Error> {
    if matches!(head.framing, Framing::Length(length) if length > MAX_RESPONSE_SIZE) {
        return Err(too_long());
    }
    let mut body = Vec::new();
    let mut limited = Body::new(source, head.framing).take(MAX_RESPONSE_SIZE.saturating_add(1));
    limited
        .read_to_end(&mut body)
        .map_err(Error::of_connection)?;
    if limited.limit() == 0 {
        return Err(too_long());
    }
    Ok(Response {
        status: head.status,
        body,
    })
}

impl Head {
    /// Checks that the body is a document or what the request asks for. The end of any other body
    /// may never arrive.
    fn check(&self, expected: Content) -> Result<(), Error> {
        if self.content == expected || self.content == Content::Document {
            return Ok(());
        }
        let reason = match self.content {
            Content::OtherProtocol => "the server unexpectedly switched to another protocol",
            _ => "the response is an unexpected stream",
        };
        Err(Error::InvalidResponse(reason.to_owned()))
    }
}

impl Request<'_> {
    /// Returns the serialised request for an endpoint.
    fn to_bytes(&self, endpoint: &Endpoint) -> Vec<u8> {
        let Self {
            method,
            path,
            headers,
            body,
            files: _,
            expected: _,
        } = self;
        let length = body.len();
        let start = endpoint.request_start(method, path);
        let head = format!(
            "{start}{headers}Content-Type: application/json\r\nContent-Length: {length}\r\n\r\n"
        );
        [head.as_bytes(), body].concat()
    }
}

/// Parses the head of a response. Returns also its length, or `None` if `bytes` does not contain
/// the complete head.
fn parse(bytes: &[u8]) -> Result<Option<(Head, usize)>, Error> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut head = httparse::Response::new(&mut headers);
    let parsed = head.parse(bytes);
    let parsed =
        parsed.map_err(|error| Error::InvalidResponse(format!("not an HTTP response: {error}")))?;
    let (httparse::Status::Complete(length), Some(status)) = (parsed, head.code) else {
        return if bytes.len() > MAX_HEAD_SIZE {
            Err(headers_too_long())
        } else {
            Ok(None)
        };
    };
    let content = match status {
        101 => Content::OtherProtocol,
        // The reason of a failure is always a document.
        200..300 if is_stream(head.headers) => Content::Stream,
        _ => Content::Document,
    };
    let head = Head {
        status,
        framing: framing_of(status, head.headers, content)?,
        content,
    };
    Ok(Some((head, length)))
}

/// Determines the end of the body. Only a stream can end with the connection, because the client
/// could not detect that a document is incomplete.
fn framing_of(
    status: u16,
    headers: &[httparse::Header<'_>],
    content: Content,
) -> Result<Framing, Error> {
    if status == 101 {
        return Ok(Framing::Connection);
    }
    if status == 204 || is_interim(status) {
        return Ok(Framing::Length(0));
    }
    if let Some(encoding) = value_of(headers, "transfer-encoding") {
        let is_chunked = encoding.eq_ignore_ascii_case("chunked");
        let unknown = || Error::InvalidResponse("unknown `Transfer-Encoding`".to_owned());
        return is_chunked.then_some(Framing::ChunkSize).ok_or_else(unknown);
    }
    match value_of(headers, "content-length") {
        None if content == Content::Stream => Ok(Framing::Connection),
        length => length
            .and_then(|length| length.parse().ok())
            .map(Framing::Length)
            .ok_or_else(|| {
                Error::InvalidResponse("missing or invalid `Content-Length`".to_owned())
            }),
    }
}

/// Returns whether another response follows. A switch to another protocol is final.
fn is_interim(status: u16) -> bool {
    (100..200).contains(&status) && status != 101
}

/// Returns whether the body is a stream: events, a snapshot or a crash dump.
fn is_stream(headers: &[httparse::Header<'_>]) -> bool {
    value_of(headers, "content-type").is_some_and(|value| {
        value.starts_with("text/event-stream")
            || [STREAM_CONTENT_TYPE, DUMP_CONTENT_TYPE].contains(&value)
    })
}

/// Returns the value of a header.
fn value_of<'headers>(headers: &[httparse::Header<'headers>], name: &str) -> Option<&'headers str> {
    let mut headers = headers.iter();
    let header = headers.find(|header| header.name.eq_ignore_ascii_case(name))?;
    str::from_utf8(header.value).ok()
}

/// Returns the error for headers above the size limit.
fn headers_too_long() -> Error {
    Error::InvalidResponse(format!(
        "the size of the headers exceeds {MAX_HEAD_SIZE} bytes"
    ))
}

/// Returns the error for a response above the size limit.
fn too_long() -> Error {
    Error::InvalidResponse(format!("the size exceeds {MAX_RESPONSE_SIZE} bytes"))
}

#[cfg(test)]
mod tests;
