//! The delivery of a batch to the collector, or to a file.

use std::fs::File;
use std::io::{self, ErrorKind, Write};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::connection::{Address, Connection};
use crate::settings::{ExporterSettings, Headers};

/// The maximum size of the head of a response.
const MAX_HEAD_SIZE: usize = 16 << 10;

/// The maximum number of headers in a response.
const MAX_HEADERS: usize = 64;

/// The wait before the first repetition. Each further wait is twice as long.
const FIRST_WAIT: Duration = Duration::from_millis(200);

/// The open destination of the spans.
#[derive(Debug)]
pub(crate) enum Destination {
    /// A collector that receives HTTP requests.
    Collector {
        /// The address.
        address: Address,
        /// The head of each request, without the size of the body.
        head: String,
        /// The time limit for a batch, including repetitions.
        timeout: Duration,
    },
    /// A file, to which each batch is appended as a line.
    File(LineFile<File>),
}

/// A file of lines, to which several processes can append.
#[derive(Debug)]
pub(crate) struct LineFile<Output> {
    /// The file.
    file: Output,
    /// Whether the last write of this process ended within a line, for example because the file
    /// system was full. Another process may have written since, so the part cannot be removed.
    is_torn: bool,
}

impl<Output: Write> LineFile<Output> {
    /// Returns the file, whose last line is complete.
    pub(crate) fn new(file: Output) -> Self {
        Self {
            file,
            is_torn: false,
        }
    }

    /// Appends a line. After an incomplete one, it begins on a new line.
    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        let start: &[u8] = if self.is_torn { b"\n" } else { b"" };
        // One write for the whole line, because several processes can append to the file.
        let text = [start, line, b"\n"].concat();
        let mut left = &*text;
        while !left.is_empty() {
            match self.file.write(left) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(count) => {
                    left = left.get(count..).unwrap_or_default();
                    self.is_torn = !left.is_empty();
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

/// The reason why a batch was not delivered.
#[derive(Debug, Error)]
pub(crate) enum DeliveryError {
    /// The connection or the write failed.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The response is not valid.
    #[error("the response is not valid HTTP")]
    InvalidResponse,
    /// The collector has refused the batch.
    #[error("the collector responded with status {0}")]
    Refused(u16),
}

impl DeliveryError {
    /// Returns whether a repetition can succeed. The status codes are those of the specification.
    fn is_temporary(&self) -> bool {
        match self {
            Self::Io(error) => error.kind() != ErrorKind::TimedOut,
            Self::InvalidResponse => false,
            Self::Refused(status) => matches!(status, 429 | 502..=504),
        }
    }
}

impl Destination {
    /// Returns the destination for a collector at this address.
    pub(crate) fn collector(
        settings: &ExporterSettings,
        headers: &Headers,
        address: Address,
    ) -> Self {
        let path = settings.endpoint.request_path();
        let host = settings.endpoint.host();
        let version = env!("CARGO_PKG_VERSION");
        let mut head = format!(
            "POST {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: kiln/{version}\r\n\
             Content-Type: application/json\r\nConnection: close\r\n"
        );
        for (name, value) in headers {
            head.extend([name, ": ", value, "\r\n"]);
        }
        Self::Collector {
            address,
            head,
            timeout: settings.timeout,
        }
    }

    /// Delivers a batch. Repeats the request after a temporary failure, until the time limit.
    pub(crate) fn deliver(&mut self, body: &[u8]) -> Result<(), DeliveryError> {
        let (address, head, timeout) = match self {
            Self::File(file) => return Ok(file.append(body)?),
            Self::Collector {
                address,
                head,
                timeout,
            } => (address, head, timeout),
        };
        let deadline = Instant::now() + *timeout;
        let request = format!("{head}Content-Length: {}\r\n\r\n", body.len());
        let request = [request.as_bytes(), body].concat();
        let mut wait = FIRST_WAIT;
        loop {
            let error = match post(address, &request, deadline) {
                Ok(200..=299) => return Ok(()),
                Ok(status) => DeliveryError::Refused(status),
                Err(error) => error,
            };
            let remaining = deadline.saturating_duration_since(Instant::now());
            if !error.is_temporary() || remaining <= wait {
                return Err(error);
            }
            std::thread::sleep(wait);
            wait *= 2;
        }
    }
}

/// Sends a request, and returns the status of the response.
fn post(address: &Address, request: &[u8], deadline: Instant) -> Result<u16, DeliveryError> {
    let connection = Connection::open(address, deadline)?;
    match connection.send_all(request) {
        // The collector may refuse a large request before its end, and the response has the reason.
        Err(error) if !is_closed(&error) => return Err(error.into()),
        Ok(()) | Err(_) => {}
    }
    let mut received = Vec::new();
    let mut piece = [0; 1024];
    // Nothing depends on the body of the response, so it is not read.
    while received.len() <= MAX_HEAD_SIZE {
        let count = connection.receive(&mut piece)?;
        if count == 0 {
            return Err(io::Error::from(ErrorKind::UnexpectedEof).into());
        }
        received.extend_from_slice(piece.get(..count).unwrap_or_default());
        let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut head = httparse::Response::new(&mut headers);
        match head.parse(&received) {
            Ok(httparse::Status::Complete(_)) => {
                return head.code.ok_or(DeliveryError::InvalidResponse);
            }
            Ok(httparse::Status::Partial) => {}
            Err(_) => break,
        }
    }
    Err(DeliveryError::InvalidResponse)
}

/// Returns whether an error of a socket means that the other side has closed it.
fn is_closed(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset
    )
}

#[cfg(test)]
mod tests;
