//! Connections to programs in the guest.

use std::io::{self, ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::endpoint::Connection;
use crate::timed_stream::{Limits, TimedStream, deadline_after, is_closed_by_peer};
use crate::{Client, Error as RequestError};

/// Maximum length of a reply in bytes.
const MAX_REPLY_SIZE: usize = 256;

/// Interval between two connection attempts to a closed port.
const INTERVAL: Duration = Duration::from_millis(2);

/// The same interval for a VM on another host, where each attempt costs a TLS handshake.
const REMOTE_INTERVAL: Duration = Duration::from_millis(20);

/// Error of a connection to a program in the guest.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum VsockError {
    /// No process serves at the socket.
    #[error("cannot connect to {}: {source}", socket.display())]
    NotConnected {
        /// The socket.
        socket: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The API of the VM is not reachable, or refused the request.
    #[error(transparent)]
    NotRequested(Box<RequestError>),
    /// Kiln refused the connection.
    #[error("the connection to port {port} of the guest was refused: {reason}")]
    Refused {
        /// The port.
        port: u32,
        /// The reason.
        reason: Refusal,
    },
    /// The connection ended before the reply arrived.
    #[error("the connection to Kiln ended early: {0}")]
    Interrupted(#[source] io::Error),
    /// The vsock driver of the guest is not active yet or does not respond.
    #[error("the connection to the guest timed out")]
    TimedOut,
}

impl VsockError {
    /// Returns whether the guest is running, but no program listens on the port.
    fn is_closed_port(&self) -> bool {
        matches!(self, Self::Refused { reason, .. } if *reason == Refusal::PortClosed)
    }
}

/// Reason for a refused connection to a program in the guest.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum Refusal {
    /// No program listens on the port.
    #[error("no program listens on the port")]
    PortClosed,
    /// The guest has too many vsock connections.
    #[error("the guest has too many connections")]
    TooManyConnections,
    /// Another reason, as reported by Kiln.
    #[error("{0}")]
    Other(String),
}

/// Connects to a vsock port of the guest, through the Unix socket in the vsock spec.
///
/// While no program listens on the port, the function retries until the timeout expires. The
/// established connection has no time limit.
///
/// ```no_run
/// use std::io::Write;
/// use std::path::Path;
/// use std::time::Duration;
///
/// let socket = Path::new("/run/web.vsock");
/// let mut agent = kiln_sdk::connect_to_guest(socket, 1024, Duration::from_secs(5))?;
/// writeln!(agent, "hello")?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Fails if no process serves at the socket, or if there is no connection within the timeout. The
/// reason is [`Refusal::PortClosed`] if the guest is running, but no program listens.
pub fn connect_to_guest(
    socket: &Path,
    port: u32,
    timeout: Duration,
) -> Result<UnixStream, VsockError> {
    GuestVsock::Socket(socket.to_owned()).connect(port, timeout)
}

/// Access to the vsock of a guest.
#[derive(Clone, Debug)]
pub(crate) enum GuestVsock {
    /// The Unix socket in the vsock spec.
    Socket(PathBuf),
    /// The API of the VM.
    Api {
        /// The client of the VM.
        client: Client,
        /// The name of the VM.
        vm: String,
    },
}

impl GuestVsock {
    /// Connects to a port. Retries until the timeout expires while the port is closed.
    pub(crate) fn connect(&self, port: u32, timeout: Duration) -> Result<UnixStream, VsockError> {
        let deadline = deadline_after(timeout);
        let interval = match self {
            Self::Api { client, .. } if client.socket().is_none() => REMOTE_INTERVAL,
            _ => INTERVAL,
        };
        let has_time = |needed| deadline.is_none_or(|deadline| Instant::now() + needed < deadline);
        let mut closed = None;
        loop {
            match self.connect_once(port, deadline) {
                Err(error) if error.is_closed_port() && has_time(interval) => {
                    closed = Some(error);
                    thread::sleep(interval);
                }
                // An earlier refusal is more informative than a timeout in any later step.
                Err(error) if !has_time(Duration::ZERO) => return Err(closed.unwrap_or(error)),
                result => return result,
            }
        }
    }

    /// Attempts a single connection.
    fn connect_once(&self, port: u32, deadline: Option<Instant>) -> Result<UnixStream, VsockError> {
        let mut stream = self.open(deadline)?;
        request_port(&mut stream, port)?;
        let stream = stream.into_unix_stream();
        stream.map_err(VsockError::Interrupted)
    }

    /// Opens a connection for the request of a port.
    fn open(&self, deadline: Option<Instant>) -> Result<Connection, VsockError> {
        match self {
            Self::Socket(socket) => match TimedStream::connect(socket, Limits::until(deadline)) {
                Ok(stream) => Ok(Connection::Socket(stream)),
                Err(error) if error.kind() == ErrorKind::TimedOut => Err(VsockError::TimedOut),
                Err(source) => Err(VsockError::NotConnected {
                    socket: socket.clone(),
                    source,
                }),
            },
            Self::Api { client, vm } => {
                let remaining =
                    deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
                Ok(client.open_vsock(vm, remaining)?)
            }
        }
    }
}

impl From<RequestError> for VsockError {
    fn from(error: RequestError) -> Self {
        match error {
            RequestError::TimedOut => Self::TimedOut,
            RequestError::Interrupted(error) => Self::Interrupted(error),
            error => Self::NotRequested(Box::new(error)),
        }
    }
}

/// Requests a connection to a port, and returns once the guest has accepted it.
fn request_port(stream: &mut Connection, port: u32) -> Result<(), VsockError> {
    match stream.send(format!("connect {port}\n").as_bytes(), &[]) {
        // Kiln can refuse the connection before it reads the request. The reply with the reason can
        // still be read. Without a reply, the read fails.
        Err(RequestError::Interrupted(error)) if is_closed_by_peer(&error) => {}
        sent => sent?,
    }
    let reply = read_line(stream).map_err(RequestError::of_connection)?;
    if reply == "connected" {
        return Ok(());
    }
    let reason = match reply.strip_prefix("refused ").unwrap_or(&reply) {
        "port-closed" => Refusal::PortClosed,
        "too-many-connections" => Refusal::TooManyConnections,
        other => Refusal::Other(other.to_owned()),
    };
    Err(VsockError::Refused { port, reason })
}

/// Reads one line and no further byte, because the following data comes from the guest.
fn read_line(stream: &mut impl Read) -> io::Result<String> {
    let mut line = Vec::new();
    let mut byte = [0];
    while line.len() < MAX_REPLY_SIZE {
        stream.read_exact(&mut byte)?;
        if byte == *b"\n" {
            break;
        }
        line.extend_from_slice(&byte);
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

#[cfg(test)]
mod tests;
