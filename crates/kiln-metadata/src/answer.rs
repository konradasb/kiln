//! HTTP requests and responses.
//!
//! The protocol is version 2 of the EC2 instance metadata service, which cloud software supports. A
//! `PUT` request returns a token, and a `GET` request with this token returns a value.

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::document;
use crate::tokens::Tokens;

/// The maximum size of a request in bytes.
pub(crate) const MAX_REQUEST_SIZE: usize = 8 << 10;

/// The maximum number of headers.
const MAX_HEADERS: usize = 64;

/// The path that issues tokens.
const TOKEN_PATH: &str = "/latest/api/token";

/// The headers for the requested lifetime of a token, in seconds.
const LIFETIME_HEADERS: [&str; 2] = [
    "X-aws-ec2-metadata-token-ttl-seconds",
    "X-metadata-token-ttl-seconds",
];

/// The headers for the token.
const TOKEN_HEADERS: [&str; 2] = ["X-aws-ec2-metadata-token", "X-metadata-token"];

/// The maximum lifetime of a token.
const MAX_LIFETIME: Duration = Duration::from_hours(6);

/// The content type of all responses except JSON.
const TEXT: &str = "text/plain; charset=utf-8";

/// Returns the response to a request, or `None` while its header section is incomplete.
pub(crate) fn answer(
    request: &[u8],
    metadata: &Value,
    tokens: &mut Tokens,
    now: Instant,
) -> Option<Vec<u8>> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut head = httparse::Request::new(&mut headers);
    let response = match head.parse(request) {
        Ok(httparse::Status::Complete(_)) => respond(&head, metadata, tokens, now),
        Ok(httparse::Status::Partial) if request.len() < MAX_REQUEST_SIZE => return None,
        Ok(httparse::Status::Partial) | Err(httparse::Error::TooManyHeaders) => Response::error(
            "431 Request Header Fields Too Large",
            "The request header section is too large.",
        ),
        Err(_) => Response::error("400 Bad Request", "The request is not valid HTTP."),
    };
    Some(response.to_bytes())
}

/// Returns the response to a valid HTTP request.
fn respond(
    request: &httparse::Request<'_, '_>,
    metadata: &Value,
    tokens: &mut Tokens,
    now: Instant,
) -> Response {
    let target = request.path.unwrap_or_default();
    let path = target.split_once('?').map_or(target, |(path, _)| path);
    match request.method.unwrap_or_default() {
        "PUT" if path == TOKEN_PATH => issue_token(request, tokens, now),
        "PUT" => Response::error(
            "404 Not Found",
            "PUT is supported only for /latest/api/token.",
        ),
        "GET" => {
            let token = header(request, &TOKEN_HEADERS);
            if !token.is_some_and(|token| tokens.accept(token, now)) {
                return Response::error(
                    "401 Unauthorized",
                    "A token is required. Request one with PUT /latest/api/token.",
                );
            }
            let Some(value) = document::find(metadata, path) else {
                return Response::error("404 Not Found", "The metadata has no value at this path.");
            };
            if wants_json(request) {
                Response::ok("application/json", value.to_string())
            } else {
                Response::ok(TEXT, document::as_text(value))
            }
        }
        _ => Response {
            headers: "Allow: GET, PUT\r\n".to_owned(),
            ..Response::error("405 Method Not Allowed", "Only GET and PUT are supported.")
        },
    }
}

/// Issues a token.
fn issue_token(request: &httparse::Request<'_, '_>, tokens: &mut Tokens, now: Instant) -> Response {
    // Proxies add this header. An open proxy in the guest would otherwise give tokens to its
    // clients.
    if header(request, &["X-Forwarded-For"]).is_some() {
        return Response::error("403 Forbidden", "Tokens are not issued through a proxy.");
    }
    let seconds = header(request, &LIFETIME_HEADERS)
        .and_then(|value| str::from_utf8(value).ok()?.trim().parse().ok())
        .filter(|seconds| (1..=MAX_LIFETIME.as_secs()).contains(seconds));
    let Some(seconds) = seconds else {
        return Response::error(
            "400 Bad Request",
            "X-aws-ec2-metadata-token-ttl-seconds must be 1 to 21600.",
        );
    };
    let Ok(token) = tokens.issue(Duration::from_secs(seconds), now) else {
        return Response::error(
            "503 Service Unavailable",
            "The host cannot generate random numbers.",
        );
    };
    // Client libraries read the granted lifetime from the response.
    let headers = LIFETIME_HEADERS.map(|name| format!("{name}: {seconds}\r\n"));
    Response {
        headers: headers.concat(),
        ..Response::ok(TEXT, token)
    }
}

/// Returns the value of the first header with one of these names.
fn header<'request>(
    request: &httparse::Request<'_, 'request>,
    names: &[&str],
) -> Option<&'request [u8]> {
    let mut headers = request.headers.iter();
    let is_one = |header: &&httparse::Header<'_>| {
        names
            .iter()
            .any(|name| header.name.eq_ignore_ascii_case(name))
    };
    headers.find(is_one).map(|header| header.value)
}

/// Returns whether the client accepts JSON explicitly.
fn wants_json(request: &httparse::Request<'_, '_>) -> bool {
    let accepted = header(request, &["Accept"]).unwrap_or_default();
    accepted.split(|byte| *byte == b',').any(|kind| {
        let kind = kind.split(|byte| *byte == b';').next().unwrap_or_default();
        kind.trim_ascii().eq_ignore_ascii_case(b"application/json")
    })
}

/// An HTTP response.
struct Response {
    /// The status code and its reason phrase.
    status: &'static str,
    /// The content type of the body.
    content_type: &'static str,
    /// Additional headers, each with its line terminator.
    headers: String,
    /// The value, or an error message.
    body: String,
}

impl Response {
    /// Returns a successful response.
    fn ok(content_type: &'static str, body: String) -> Self {
        Self {
            status: "200 OK",
            content_type,
            headers: String::new(),
            body,
        }
    }

    /// Returns an error response.
    fn error(status: &'static str, reason: &str) -> Self {
        Self {
            status,
            content_type: TEXT,
            headers: String::new(),
            body: format!("{reason}\n"),
        }
    }

    /// Returns the encoded response.
    fn to_bytes(&self) -> Vec<u8> {
        let Self {
            status,
            content_type,
            headers,
            body,
        } = self;
        let length = body.len();
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {length}\r\n\
             {headers}Connection: close\r\n\r\n{body}"
        )
        .into_bytes()
    }
}

#[cfg(test)]
mod tests;
