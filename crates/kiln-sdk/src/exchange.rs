//! A single HTTP/1.1 request and its response.
//!
//! The VM process may be compromised by its guest, so the client parses responses as untrusted
//! input.

use std::io::{ErrorKind, Read};
use std::os::fd::BorrowedFd;

use kiln_api::STREAM_CONTENT_TYPE;

use crate::Error;
use crate::endpoint::{Connection, Endpoint};
use crate::timed_stream::Limits;

/// Maximum size of a response in bytes, including the headers.
const MAX_RESPONSE_SIZE: usize = 16 << 20;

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
    /// Whether the body lasts until the connection closes.
    pub(crate) is_stream: bool,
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
    converse(endpoint, limits, request, 16 << 10).map(|(response, _)| response)
}

/// Sends a request whose response lasts until the connection closes. Returns the connection, from
/// which the body can be read, or the response if it is an ordinary one.
pub(crate) fn open_stream(
    endpoint: &Endpoint,
    limits: Limits,
    request: &Request<'_>,
) -> Result<Result<Connection, Response>, Error> {
    // Reads single bytes, because the data after the headers belongs to the caller.
    let (response, stream) = converse(endpoint, limits, request, 1)?;
    Ok(if response.is_stream {
        Ok(stream)
    } else {
        Err(response)
    })
}

/// Sends a request, and reads the response in pieces of `piece_size` bytes. Returns the response
/// and the connection.
fn converse(
    endpoint: &Endpoint,
    limits: Limits,
    request: &Request<'_>,
    piece_size: usize,
) -> Result<(Response, Connection), Error> {
    let mut stream = endpoint.connect(limits)?;
    stream.send(&request.to_bytes(), request.files)?;

    let mut received = Vec::new();
    let mut piece = vec![0; piece_size];
    loop {
        let count = stream.read(&mut piece).map_err(Error::of_connection)?;
        let Some(new) = piece.get(..count).filter(|new| !new.is_empty()) else {
            return Err(Error::Interrupted(ErrorKind::UnexpectedEof.into()));
        };
        received.extend_from_slice(new);
        if let Some(response) = parse(&received)? {
            return Ok((response, stream));
        }
    }
}

impl Request<'_> {
    /// Returns the serialised request.
    fn to_bytes(&self) -> Vec<u8> {
        let Self {
            method,
            path,
            headers,
            body,
            files: _,
        } = self;
        let length = body.len();
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: kiln\r\n{headers}\
             Content-Type: application/json\r\nContent-Length: {length}\r\n\r\n"
        );
        [head.as_bytes(), body].concat()
    }
}

/// Parses a response. Returns `None` if `bytes` does not contain the complete response.
fn parse(bytes: &[u8]) -> Result<Option<Response>, Error> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut head = httparse::Response::new(&mut headers);
    let parsed = head.parse(bytes);
    let parsed =
        parsed.map_err(|error| Error::InvalidResponse(format!("not an HTTP response: {error}")))?;
    let (httparse::Status::Complete(head_length), Some(status)) = (parsed, head.code) else {
        return if bytes.len() > MAX_RESPONSE_SIZE {
            Err(too_long())
        } else {
            Ok(None)
        };
    };
    let is_stream = status == 101 || is_stream(head.headers);
    let length = if is_stream || status == 204 {
        0
    } else {
        body_length(head.headers)?
    };
    let end = head_length.checked_add(length);
    let end = end.filter(|end| *end <= MAX_RESPONSE_SIZE);
    let body = bytes.get(head_length..end.ok_or_else(too_long)?);
    Ok(body.map(|body| Response {
        status,
        body: body.to_vec(),
        is_stream,
    }))
}

/// Returns the length of the body in bytes.
fn body_length(headers: &[httparse::Header<'_>]) -> Result<usize, Error> {
    value_of(headers, "content-length")
        .and_then(|length| length.parse().ok())
        .ok_or_else(|| Error::InvalidResponse("missing or invalid `Content-Length`".to_owned()))
}

/// Returns whether the body lasts until the connection closes, as for events and streamed
/// snapshots.
fn is_stream(headers: &[httparse::Header<'_>]) -> bool {
    value_of(headers, "content-type")
        .is_some_and(|value| value.starts_with("text/event-stream") || value == STREAM_CONTENT_TYPE)
}

/// Returns the value of a header.
fn value_of<'headers>(headers: &[httparse::Header<'headers>], name: &str) -> Option<&'headers str> {
    let mut headers = headers.iter();
    let header = headers.find(|header| header.name.eq_ignore_ascii_case(name))?;
    str::from_utf8(header.value).ok()
}

/// Returns the error for a response above the size limit.
fn too_long() -> Error {
    Error::InvalidResponse(format!("the size exceeds {MAX_RESPONSE_SIZE} bytes"))
}

#[cfg(test)]
mod tests;
