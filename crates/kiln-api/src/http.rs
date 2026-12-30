//! Minimal HTTP/1.1 implementation for the API.
//!
//! Unsupported or ambiguous input is refused, never guessed: chunked bodies, contradictory lengths
//! and folded header lines.

use kiln_error_codes::ErrorCode;
use kiln_trace::TraceContext;
use serde::Serialize;

use crate::Problem;

/// The maximum size of the request line and the headers.
const MAX_HEAD_SIZE: usize = 16 << 10;

/// The maximum size of a request body.
const MAX_BODY_SIZE: usize = 1 << 20;

/// The maximum number of headers in a request.
const MAX_HEADERS: usize = 64;

/// The maximum size of a request.
pub(crate) const MAX_REQUEST_SIZE: usize = MAX_HEAD_SIZE + MAX_BODY_SIZE;

/// The initial capacity for a document. It fits the description of a VM with a few devices, so that
/// the serialisation does not have to enlarge the buffer.
const TYPICAL_DOCUMENT_LEN: usize = 4 << 10;

/// The interim response to a client that waits for permission to send the body.
pub(crate) const CONTINUE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";

/// A request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Request {
    /// The method, such as `GET`.
    pub(crate) method: String,
    /// The request target: a path with an optional query.
    pub(crate) target: String,
    /// The body.
    pub(crate) body: Vec<u8>,
    /// Whether another request can follow.
    pub(crate) persistence: Persistence,
    /// The protocols in the header `Upgrade`.
    pub(crate) upgrades: Vec<String>,
    /// The number of the last event that a reconnecting client has received.
    pub(crate) last_event_id: Option<u64>,
    /// The position of the request in a trace of the client.
    pub(crate) trace_parent: Option<TraceContext>,
}

impl Request {
    /// Returns whether the client requests an upgrade to this protocol.
    pub(crate) fn wants_upgrade_to(&self, protocol: &str) -> bool {
        let mut upgrades = self.upgrades.iter();
        upgrades.any(|name| name.eq_ignore_ascii_case(protocol))
    }
}

/// What happens to a connection after a response.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Persistence {
    /// The connection remains open for the next request.
    KeepAlive,
    /// The connection is closed.
    Close,
}

/// The result of parsing the received bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Parsed {
    /// An incomplete request.
    Beginning,
    /// A request without its body, which the client sends after `100 Continue`.
    AwaitsContinue,
    /// A complete request.
    Request {
        /// The request.
        request: Request,
        /// The size of the request in bytes.
        length: usize,
    },
}

/// Parses the request at the start of the received bytes.
pub(crate) fn parse(bytes: &[u8]) -> Result<Parsed, Box<Problem>> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut head = httparse::Request::new(&mut headers);
    let head_length = match head.parse(bytes) {
        Ok(httparse::Status::Complete(length)) if length <= MAX_HEAD_SIZE => length,
        Ok(httparse::Status::Partial) if bytes.len() <= MAX_HEAD_SIZE => {
            return Ok(Parsed::Beginning);
        }
        Ok(_) | Err(httparse::Error::TooManyHeaders) => {
            return Err(too_large("the request head", MAX_HEAD_SIZE));
        }
        Err(error) => return Err(malformed(format!("invalid HTTP request: {error}"))),
    };
    let fields = HeaderFields::read(head.headers)?;
    let length = head_length.saturating_add(fields.body_length);
    let Some(body) = bytes.get(head_length..length) else {
        let has_body_begun = bytes.len() > head_length;
        return Ok(if fields.awaits_continue && !has_body_begun {
            Parsed::AwaitsContinue
        } else {
            Parsed::Beginning
        });
    };
    // HTTP/1.0 connections are not persistent.
    let (persistence, upgrades) = if head.version == Some(1) {
        (fields.persistence, fields.upgrades)
    } else {
        (Persistence::Close, Vec::new())
    };
    let request = Request {
        method: head.method.unwrap_or_default().to_owned(),
        target: head.path.unwrap_or_default().to_owned(),
        body: body.to_vec(),
        persistence,
        upgrades,
        last_event_id: fields.last_event_id,
        trace_parent: fields.trace_parent,
    };
    Ok(Parsed::Request { request, length })
}

/// The relevant header fields.
struct HeaderFields {
    /// The size of the body.
    body_length: usize,
    /// Whether the client waits for `100 Continue`.
    awaits_continue: bool,
    /// What happens to the connection after the response.
    persistence: Persistence,
    /// The protocols in the header `Upgrade`.
    upgrades: Vec<String>,
    /// The number of the last event that the client has received.
    last_event_id: Option<u64>,
    /// The position of the request in a trace of the client.
    trace_parent: Option<TraceContext>,
}

impl HeaderFields {
    /// Parses the header fields.
    fn read(headers: &[httparse::Header<'_>]) -> Result<Self, Box<Problem>> {
        let mut body_length = None;
        let mut fields = Self {
            body_length: 0,
            awaits_continue: false,
            persistence: Persistence::KeepAlive,
            upgrades: Vec::new(),
            last_event_id: None,
            trace_parent: None,
        };
        let mut wants_upgrade = false;
        for header in headers {
            let is = |name: &str| header.name.eq_ignore_ascii_case(name);
            let has = |word: &str| {
                let mut words = header.value.split(|byte| *byte == b',');
                words.any(|other| other.trim_ascii().eq_ignore_ascii_case(word.as_bytes()))
            };
            if is("transfer-encoding") {
                return Err(malformed(
                    "`Transfer-Encoding` is not supported; use `Content-Length`",
                ));
            } else if is("content-length") {
                let length = body_size(header.value)?;
                if body_length.is_some_and(|other| other != length) {
                    return Err(malformed("contradictory `Content-Length` headers"));
                }
                body_length = Some(length);
            } else if is("expect") && has("100-continue") {
                fields.awaits_continue = true;
            } else if is("connection") {
                if has("close") {
                    fields.persistence = Persistence::Close;
                }
                wants_upgrade |= has("upgrade");
            } else if is("last-event-id") {
                fields.last_event_id = event_id(header.value)?;
            } else if is("traceparent") {
                // W3C Trace Context requires that a server ignores an invalid value.
                let value = str::from_utf8(header.value).ok();
                fields.trace_parent = value.and_then(TraceContext::parse);
            } else if is("upgrade") {
                let names = String::from_utf8_lossy(header.value);
                let names = names.split(',').map(|name| name.trim().to_owned());
                fields.upgrades.extend(names);
            }
        }
        // Without `Connection: Upgrade`, a proxy may have forwarded the header by mistake.
        if !wants_upgrade {
            fields.upgrades.clear();
        }
        fields.body_length = body_length.unwrap_or_default();
        Ok(fields)
    }
}

/// Parses the value of `Content-Length`.
fn body_size(digits: &[u8]) -> Result<usize, Box<Problem>> {
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return Err(malformed("`Content-Length` is not a number"));
    }
    let length = str::from_utf8(digits)
        .ok()
        .and_then(|digits| digits.parse().ok());
    // A number that overflows is also too large.
    length
        .filter(|length| *length <= MAX_BODY_SIZE)
        .ok_or_else(|| too_large("the body", MAX_BODY_SIZE))
}

/// Parses an event number. An empty value means that the client has received no event.
fn event_id(digits: &[u8]) -> Result<Option<u64>, Box<Problem>> {
    if digits.is_empty() {
        return Ok(None);
    }
    let id = str::from_utf8(digits)
        .ok()
        .and_then(|digits| digits.parse().ok());
    id.map(Some)
        .ok_or_else(|| malformed("`Last-Event-ID` is not an event number"))
}

/// Returns the problem for a malformed request.
pub(crate) fn malformed(detail: impl Into<String>) -> Box<Problem> {
    Box::new(Problem::new(ErrorCode::MalformedRequest, detail))
}

/// Returns the problem for a part of a request that is too large.
fn too_large(part: &str, limit: usize) -> Box<Problem> {
    let detail = format!("{part} exceeds the maximum size of {limit} bytes");
    Box::new(Problem::new(ErrorCode::RequestTooLarge, detail))
}

/// A response.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Response {
    /// The status.
    status: u16,
    /// Additional headers.
    headers: Vec<(&'static str, String)>,
    /// The body.
    body: Vec<u8>,
    /// The error code, if the request has failed.
    error_code: Option<String>,
}

impl Response {
    /// Returns a response without a body.
    pub(crate) fn empty(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            error_code: None,
        }
    }

    /// Returns a response with a JSON document.
    pub(crate) fn json(status: u16, document: &impl Serialize) -> Self {
        Self::document(status, "application/json", document)
    }

    /// Returns a response with a body of another type.
    pub(crate) fn text(status: u16, content_type: &str, text: String) -> Self {
        Self {
            body: text.into_bytes(),
            ..Self::empty(status).with_header("Content-Type", content_type)
        }
    }

    /// Returns the response for an error.
    pub(crate) fn problem(problem: &Problem) -> Self {
        Self {
            error_code: Some(problem.code.clone()),
            ..Self::document(problem.status, "application/problem+json", problem)
        }
    }

    /// Returns a response with a JSON document of this media type.
    fn document(status: u16, content_type: &str, document: &impl Serialize) -> Self {
        let mut body = Vec::with_capacity(TYPICAL_DOCUMENT_LEN);
        match serde_json::to_writer(&mut body, document) {
            Ok(()) => Self {
                body,
                ..Self::empty(status).with_header("Content-Type", content_type)
            },
            Err(error) => {
                log::error!("cannot serialise a document: {error}");
                Self::empty(500)
            }
        }
    }

    /// Adds a header.
    pub(crate) fn with_header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    /// Returns the head of a response of unknown size, which ends with the connection.
    pub(crate) fn beginning_of(content_type: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nCache-Control: no-store\r\n\
             Connection: close\r\n\r\n"
        )
        .into_bytes()
    }

    /// Returns the status.
    pub(crate) fn status(&self) -> u16 {
        self.status
    }

    /// Returns the error code, if the request has failed.
    pub(crate) fn error_code(&self) -> Option<&str> {
        self.error_code.as_deref()
    }

    /// Serialises the response.
    pub(crate) fn to_bytes(&self, persistence: Persistence) -> Vec<u8> {
        let mut bytes = self.head(persistence);
        bytes.extend_from_slice(&self.body);
        bytes
    }

    /// Serialises the response without its body, as a client expects it after a `HEAD` request.
    pub(crate) fn head(&self, persistence: Persistence) -> Vec<u8> {
        let mut head = format!("HTTP/1.1 {} {}\r\n", self.status, reason(self.status));
        for (name, value) in &self.headers {
            head.extend([name, ": ", value, "\r\n"]);
        }
        // A status without a body must not have a `Content-Length`.
        if self.status != 204 {
            head.extend(["Content-Length: ", &self.body.len().to_string(), "\r\n"]);
        }
        if persistence == Persistence::Close {
            head.push_str("Connection: close\r\n");
        }
        head.push_str("\r\n");
        head.into_bytes()
    }
}

/// Returns the reason phrase of a status, which is informative only.
fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Content Too Large",
        422 => "Unprocessable Content",
        426 => "Upgrade Required",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Internal Server Error",
    }
}

#[cfg(test)]
mod tests;
