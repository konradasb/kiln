//! HTTP client for the APIs of the VMMs on Unix sockets.
//!
//! Its latency is part of the measured time, so it is minimal: one request with JSON on each
//! connection.

use std::fs::File;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kiln_unix_socket::send_with_files;
use serde_json::Value;
use thiserror::Error;

/// The time limit for a response. The longest request is that for a large snapshot.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(300);

/// The time limit until a VMM serves its API.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(5);

/// The interval between two attempts to connect to a new VMM. A result that includes the start of a
/// VMM has an error of up to this interval.
const CONNECTION_INTERVAL: Duration = Duration::from_micros(50);

/// The maximum size of a response body.
const BODY_LIMIT: u64 = 1024 * 1024;

/// The error of a request.
#[derive(Debug, Error)]
pub(crate) enum ApiError {
    /// The connection failed, or the response is not HTTP.
    #[error("{request}: {source}")]
    Connection {
        /// The method and the path of the request.
        request: String,
        /// The cause.
        source: io::Error,
    },
    /// The VMM refused the request.
    #[error("{request}: {status}: {body}")]
    Refused {
        /// The method and the path of the request.
        request: String,
        /// The status line of the response.
        status: String,
        /// The body with the reason.
        body: String,
    },
}

/// The API of a VMM.
#[derive(Debug)]
pub(crate) struct ApiSocket {
    /// The path of the socket.
    path: PathBuf,
}

impl ApiSocket {
    /// Waits until a VMM listens on `path`.
    pub(crate) fn connect(path: &Path) -> Result<Self, ApiError> {
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        loop {
            match UnixStream::connect(path) {
                Ok(_) => {
                    return Ok(Self {
                        path: path.to_owned(),
                    });
                }
                Err(source) if Instant::now() > deadline => {
                    let request = format!("connect to {}", path.display());
                    return Err(ApiError::Connection { request, source });
                }
                Err(_) => std::thread::sleep(CONNECTION_INTERVAL),
            }
        }
    }

    /// Sends a request, and returns the body of the response.
    pub(crate) fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<String, ApiError> {
        self.answer(method, path, body, &[])
    }

    /// Like [`Self::request`], and sends open files with the request.
    pub(crate) fn request_with_files(
        &self,
        method: &str,
        path: &str,
        body: &Value,
        files: &[File],
    ) -> Result<String, ApiError> {
        self.answer(method, path, Some(body), files)
    }

    /// Sends a `POST` request to change the protocol of the connection, and returns the connection.
    /// The VMM must not send first.
    pub(crate) fn upgrade(
        &self,
        path: &str,
        protocol: &str,
        body: &Value,
    ) -> Result<UnixStream, ApiError> {
        let request = format!("POST {path}");
        let failed = |source| ApiError::Connection {
            request: request.clone(),
            source,
        };
        let body = body.to_string();
        let head = format!(
            "{request} HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: {protocol}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        let mut stream = UnixStream::connect(&self.path).map_err(failed)?;
        stream
            .write_all(&[head.as_bytes(), body.as_bytes()].concat())
            .map_err(failed)?;
        let response = Response::read(BufReader::new(&stream)).map_err(failed)?;
        let Response { status, body } = response;
        if status.starts_with("101") {
            return Ok(stream);
        }
        Err(ApiError::Refused {
            request,
            status,
            body,
        })
    }

    /// Sends a request with any number of files, and checks the status of the response.
    fn answer(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        files: &[File],
    ) -> Result<String, ApiError> {
        let request = format!("{method} {path}");
        let response =
            self.exchange(method, path, body, files)
                .map_err(|source| ApiError::Connection {
                    request: request.clone(),
                    source,
                })?;
        if response.is_success() {
            Ok(response.body)
        } else {
            let Response { status, body } = response;
            Err(ApiError::Refused {
                request,
                status,
                body,
            })
        }
    }

    /// Sends a request on a new connection, and reads the response.
    fn exchange(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        files: &[File],
    ) -> io::Result<Response> {
        let mut stream = UnixStream::connect(&self.path)?;
        stream.set_read_timeout(Some(RESPONSE_TIMEOUT))?;
        let body = body.map_or_default(Value::to_string);
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAccept: application/json\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        // A single write wakes the VMM only once.
        let request = [head.as_bytes(), body.as_bytes()].concat();
        let sent = if files.is_empty() {
            0
        } else {
            let files: Vec<_> = files.iter().map(AsFd::as_fd).collect();
            send_with_files(&stream, &request, &files)?
        };
        stream.write_all(request.get(sent..).unwrap_or_default())?;
        Response::read(BufReader::new(stream))
    }
}

/// The relevant parts of a response.
#[derive(Debug, PartialEq)]
struct Response {
    /// The status code and the reason phrase, such as `204 No Content`.
    status: String,
    /// The body.
    body: String,
}

impl Response {
    /// Reads a response up to the end of its body.
    fn read(mut reader: impl BufRead) -> io::Result<Self> {
        let malformed = || io::Error::new(ErrorKind::InvalidData, "malformed response");
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let (_, status) = line.trim_end().split_once(' ').ok_or_else(malformed)?;
        let status = status.trim_end().to_owned();
        let mut length: u64 = 0;
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            if line.trim_end().is_empty() {
                break;
            }
            let (name, value) = line.split_once(':').ok_or_else(malformed)?;
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().map_err(|_| malformed())?;
            }
        }
        let length = length.min(BODY_LIMIT);
        let mut body = String::new();
        if u64::try_from(reader.take(length).read_to_string(&mut body)?) != Ok(length) {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        Ok(Self { status, body })
    }

    /// Returns whether the request succeeded.
    fn is_success(&self) -> bool {
        self.status.starts_with('2')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_response_without_a_body_ends_after_the_headers() {
        let bytes = b"HTTP/1.1 204 \r\nServer: Firecracker API\r\nConnection: keep-alive\r\n\r\n";
        let response = Response::read(&bytes[..]).unwrap();
        assert!(response.is_success());
        assert_eq!(response.body, "");
    }

    #[test]
    fn an_error_response_contains_the_reason() {
        let bytes = b"HTTP/1.1 400 Bad Request\r\ncontent-length: 5\r\n\r\nwrong and more";
        let response = Response::read(&bytes[..]).unwrap();
        assert!(!response.is_success());
        assert_eq!(
            (response.status.as_str(), response.body.as_str()),
            ("400 Bad Request", "wrong")
        );
    }

    #[test]
    fn an_incomplete_response_is_an_error() {
        let response = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nwrong";
        assert!(Response::read(&response[..]).is_ok());
        // The VMM ended within the line of a header, after it, or within the body.
        for length in [20, 36, response.len() - 1] {
            assert!(Response::read(&response[..length]).is_err(), "{length}");
        }
    }

    #[test]
    fn an_invalid_response_is_an_error() {
        assert!(Response::read(&b"nonsense"[..]).is_err());
        assert!(Response::read(&b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n"[..]).is_err());
    }
}
