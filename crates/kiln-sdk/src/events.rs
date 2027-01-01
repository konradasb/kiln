//! The event stream of a VM.
//!
//! The end of a connection is not the end of the VM. The process of the VM closes the streams of
//! slow clients, and a gateway can close any connection, for example after a time without events.
//! The iterator therefore requests the events again after the last one that it has received.

use std::io::{self, BufRead, BufReader, Read};
use std::time::{Duration, Instant};

use kiln_api::Event;
use kiln_error_codes::ErrorCode;

use crate::client::read;
use crate::endpoint::Connection;
use crate::exchange::Body;
use crate::{Client, Error};

/// Maximum length of a line in bytes. The sender is untrusted.
const MAX_LINE_SIZE: u64 = 1 << 20;

/// The number of consecutive attempts to open the stream before its error is final.
const MAX_ATTEMPTS: u32 = 5;

/// The pause before the first attempt. Each further pause is twice as long.
const FIRST_PAUSE: Duration = Duration::from_millis(100);

/// The maximum pause between two attempts. After a stream that has lasted for this time, the next
/// pause is the first one again.
const MAX_PAUSE: Duration = Duration::from_secs(5);

/// The events of a VM, returned by [`Client::events`](crate::Client::events).
///
/// The iterator blocks until the next event. If the server or a gateway closes the connection, the
/// iterator connects again, and continues after the last event. It ends when the VM is deleted or
/// its process ends. An error is the last item. It follows five failed attempts to connect within
/// a few seconds, or an error that another attempt cannot fix.
///
/// A gateway on another host may close each connection, or refuse it, once the VM has no process.
/// If all five attempts fail and the last one fails in this way, the iterator ends without an
/// error.
#[derive(Debug)]
pub struct Events {
    /// The client that requests the events.
    client: Client,
    /// The name of the VM.
    name: String,
    /// The number of the last event, or of the one before the first.
    last: Option<u64>,
    /// The open stream, or `None` after the end or an error.
    stream: Option<Stream>,
    /// The next pause.
    pause: Duration,
}

/// An open connection with the event stream.
#[derive(Debug)]
struct Stream {
    /// The body of the response.
    body: BufReader<Body<Connection>>,
    /// The time of the response.
    opened: Instant,
}

/// What a failed attempt to open the stream shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Failure {
    /// The VM no longer exists, or has no process.
    Gone,
    /// A gateway has no connection to the VM. The VM may be gone.
    Unreachable,
    /// Another attempt may succeed.
    Temporary,
    /// Another attempt fails too.
    Final,
}

impl Failure {
    /// Classifies an error. `is_remote` is whether the VM is on another host.
    fn of(error: &Error, is_remote: bool) -> Self {
        match error {
            Error::NotConnected { source, .. } => match source.kind() {
                // The last one is the error for a socket of another process at the same path.
                io::ErrorKind::NotFound
                | io::ErrorKind::ConnectionRefused
                | io::ErrorKind::AddrInUse => Self::Gone,
                _ => Self::Temporary,
            },
            Error::Interrupted(_) if is_remote => Self::Unreachable,
            Error::HostNotReached { source, .. }
                if source.kind() == io::ErrorKind::ConnectionRefused =>
            {
                Self::Unreachable
            }
            Error::AccessDenied | Error::Cancelled | Error::InvalidRequest(_) => Self::Final,
            error if error.code() == Some(ErrorCode::VmNotFound) => Self::Gone,
            _ => Self::Temporary,
        }
    }
}

impl Stream {
    /// Returns the stream in a response that has just arrived.
    fn new(body: Body<Connection>) -> Self {
        Self {
            body: BufReader::new(body),
            opened: Instant::now(),
        }
    }

    /// Reads the next event. Returns `None` at the end of the stream.
    fn read_next(&mut self) -> Result<Option<Event>, Error> {
        loop {
            let mut line = Vec::new();
            let mut limited = self.body.by_ref().take(MAX_LINE_SIZE);
            let read_line = limited.read_until(b'\n', &mut line);
            read_line.map_err(Error::of_connection)?;
            let Some(line) = line.strip_suffix(b"\n") else {
                return if line.len() < usize::try_from(MAX_LINE_SIZE).unwrap_or(usize::MAX) {
                    // An incomplete line at the end of the stream is not an event.
                    Ok(None)
                } else {
                    Err(Error::InvalidResponse(
                        "an event exceeds the maximum size".to_owned(),
                    ))
                };
            };
            // The event number is also part of the document. Other fields of the stream are
            // ignored, so a newer Kiln can add some.
            if let Some(document) = line.strip_prefix(b"data:") {
                return read(document).map(Some);
            }
        }
    }
}

impl Events {
    /// Opens the event stream of a VM. The process refuses it while it has too many streams, which
    /// can change soon. All other errors are returned at once.
    pub(crate) fn open(client: Client, name: &str, after: Option<u64>) -> Result<Self, Error> {
        let limits = client.limits();
        let mut events = Self {
            client,
            name: name.to_owned(),
            last: after,
            stream: None,
            pause: FIRST_PAUSE,
        };
        let mut attempts = 1..MAX_ATTEMPTS;
        loop {
            match events.client.open_events(name, after, limits.clone()) {
                Ok(body) => {
                    events.stream = Some(Stream::new(body));
                    return Ok(events);
                }
                Err(error)
                    if error.code() == Some(ErrorCode::HostExhausted)
                        && attempts.next().is_some() =>
                {
                    let paused = limits.pause(events.next_pause());
                    paused.map_err(Error::of_connection)?;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Returns the pause before the next attempt.
    fn next_pause(&mut self) -> Duration {
        let pause = self.pause;
        self.pause = pause.saturating_mul(2).min(MAX_PAUSE);
        pause
    }

    /// Opens the stream again after the last event. Returns `None` if the VM no longer exists.
    fn reopen(&mut self) -> Result<Option<Stream>, Error> {
        let mut attempts = 1..MAX_ATTEMPTS;
        loop {
            // The time limit of the client applies to each attempt, and not to the pause.
            let mut limits = self.client.limits();
            limits.deadline = None;
            let paused = limits.pause(self.next_pause());
            paused.map_err(Error::of_connection)?;
            let limits = self.client.limits();
            let error = match self.client.open_events(&self.name, self.last, limits) {
                Ok(body) => return Ok(Some(Stream::new(body))),
                Err(error) => error,
            };
            let failure = Failure::of(&error, self.client.is_remote());
            let is_last = attempts.next().is_none();
            match failure {
                Failure::Gone => return Ok(None),
                Failure::Unreachable if is_last => return Ok(None),
                Failure::Final => return Err(error),
                Failure::Temporary if is_last => return Err(error),
                Failure::Unreachable | Failure::Temporary => {}
            }
        }
    }

    /// Reads the next event, from another connection if necessary.
    fn read_next(&mut self) -> Result<Option<Event>, Error> {
        // The stream stays closed after the end and after an error.
        while let Some(mut stream) = self.stream.take() {
            match stream.read_next() {
                Ok(Some(event)) => {
                    self.last = Some(event.id);
                    self.stream = Some(stream);
                    return Ok(Some(event));
                }
                Ok(None) | Err(Error::Interrupted(_)) => {
                    if stream.opened.elapsed() >= MAX_PAUSE {
                        self.pause = FIRST_PAUSE;
                    }
                    // The server has a limit for the number of streams.
                    drop(stream);
                    self.stream = self.reopen()?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }
}

impl Iterator for Events {
    type Item = Result<Event, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        self.read_next().transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_vm_without_a_process_is_unreachable() {
        let refused = || io::Error::from(io::ErrorKind::ConnectionRefused);
        let lost = Error::Interrupted(io::ErrorKind::UnexpectedEof.into());
        assert_eq!(Failure::of(&lost, true), Failure::Unreachable);
        assert_eq!(Failure::of(&lost, false), Failure::Temporary);
        let not_reached = |source| Error::HostNotReached {
            address: "host:7443".to_owned(),
            source,
        };
        let failure = Failure::of(&not_reached(refused()), true);
        assert_eq!(failure, Failure::Unreachable);
        let slow = not_reached(io::ErrorKind::TimedOut.into());
        assert_eq!(Failure::of(&slow, true), Failure::Temporary);
        assert_eq!(Failure::of(&Error::AccessDenied, true), Failure::Final);
        let gone = Error::NotConnected {
            socket: "/run/web.sock".into(),
            source: refused(),
        };
        assert_eq!(Failure::of(&gone, false), Failure::Gone);
    }
}
