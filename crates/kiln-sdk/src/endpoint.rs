//! Where a VM serves its API, and connections to there.
//!
//! On the same host, that is a Unix socket. On another host, it is `kiln expose`, which forwards
//! the bytes between a TLS connection and that socket, or a gateway in front of many VMs. Requests
//! and responses are the same, but TCP cannot carry open files.

#[cfg(feature = "tls")]
mod remote;
#[cfg(feature = "tls")]
mod remote_address;
#[cfg(feature = "tls")]
mod tcp_connection;
#[cfg(feature = "tls")]
mod tls_relay;
#[cfg(feature = "tls")]
mod token_credentials;

use std::io::{self, ErrorKind, Read};
use std::os::fd::BorrowedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
#[cfg(feature = "tls")]
use std::sync::Arc;

use rustix::event::PollFlags;

use crate::Error;
use crate::created_socket::CreatedSocket;
use crate::timed_stream::{Limits, TimedStream, is_cancellation};
#[cfg(feature = "tls")]
pub use remote::RemoteError;
#[cfg(feature = "tls")]
pub(crate) use remote::RemoteHost;
#[cfg(feature = "tls")]
use remote::TlsStream;
#[cfg(feature = "tls")]
pub use token_credentials::TokenCredentials;

/// Where a VM serves its API.
#[derive(Clone, Debug)]
pub(crate) enum Endpoint {
    /// A Unix socket on this host.
    Socket(PathBuf),
    /// A Unix socket that this program has created. A connection to another one at the same path
    /// fails.
    Created(CreatedSocket),
    /// A `kiln expose` or a gateway on another host.
    #[cfg(feature = "tls")]
    Remote(Arc<RemoteHost>),
}

/// A connection to an endpoint.
#[derive(Debug)]
pub(crate) enum Connection {
    /// A connection to a Unix socket.
    Socket(TimedStream<UnixStream>),
    /// A TLS connection.
    #[cfg(feature = "tls")]
    Remote(Box<TlsStream>),
}

impl Endpoint {
    /// Returns the Unix socket, if the VM is on this host.
    #[cfg_attr(
        not(feature = "tls"),
        expect(
            clippy::unnecessary_wraps,
            reason = "with the feature `tls`, an endpoint can also be on another host"
        )
    )]
    pub(crate) fn socket(&self) -> Option<&Path> {
        match self {
            Self::Socket(socket) => Some(socket),
            Self::Created(socket) => Some(socket.path()),
            #[cfg(feature = "tls")]
            Self::Remote(_) => None,
        }
    }

    /// Returns the start of a request: its first line, and the headers that depend on the endpoint.
    /// The result can contain a secret.
    pub(crate) fn request_start(&self, method: &str, path: &str) -> String {
        match self {
            Self::Socket(_) | Self::Created(_) => {
                format!("{method} {path} HTTP/1.1\r\nHost: kiln\r\n")
            }
            #[cfg(feature = "tls")]
            Self::Remote(host) => host.request_start(method, path),
        }
    }

    /// Opens a connection.
    pub(crate) fn connect(&self, limits: Limits) -> Result<Connection, Error> {
        match self {
            Self::Socket(socket) => connect_to_socket(socket, limits),
            Self::Created(socket) => {
                let connection = connect_to_socket(socket.path(), limits)?;
                let checked = socket.check().map_err(|source| Error::NotConnected {
                    socket: socket.path().to_owned(),
                    source,
                });
                checked.map(|()| connection)
            }
            #[cfg(feature = "tls")]
            Self::Remote(host) => match host.connect(limits) {
                Ok(stream) => Ok(Connection::Remote(Box::new(stream))),
                Err(error) if is_cancellation(&error) => Err(Error::Cancelled),
                Err(source) => Err(Error::HostNotReached {
                    address: host.address().to_owned(),
                    source,
                }),
            },
        }
    }
}

/// Connects to a Unix socket.
fn connect_to_socket(socket: &Path, limits: Limits) -> Result<Connection, Error> {
    match TimedStream::connect(socket, limits) {
        Ok(stream) => Ok(Connection::Socket(stream)),
        Err(error) if error.kind() == ErrorKind::TimedOut || is_cancellation(&error) => {
            Err(Error::of_connection(error))
        }
        Err(source) => Err(Error::NotConnected {
            socket: socket.to_owned(),
            source,
        }),
    }
}

impl Connection {
    /// Sends a request with open files.
    pub(crate) fn send(&mut self, bytes: &[u8], files: &[BorrowedFd<'_>]) -> Result<(), Error> {
        let sent = match self {
            Self::Socket(stream) => stream.write_with_files(bytes, files),
            #[cfg(feature = "tls")]
            Self::Remote(_) if !files.is_empty() => return Err(Error::FilesNotSent),
            #[cfg(feature = "tls")]
            Self::Remote(stream) => remote::send(stream, bytes),
        };
        sent.map_err(Error::of_connection)
    }

    /// Waits for the start of the response. On a connection to another host, only the read of the
    /// response waits.
    pub(crate) fn wait_for_response(&self) -> Result<(), Error> {
        match self {
            Self::Socket(stream) => stream.wait(PollFlags::IN).map_err(Error::of_connection),
            #[cfg(feature = "tls")]
            Self::Remote(_) => Ok(()),
        }
    }

    /// Ends the sending direction of a connection on this host, and replaces its limits.
    pub(crate) fn finish_sending(&mut self, limits: Limits) -> Result<(), Error> {
        match self {
            Self::Socket(stream) => stream.finish_sending(limits).map_err(Error::of_connection),
            #[cfg(feature = "tls")]
            Self::Remote(_) => Ok(()),
        }
    }

    /// Removes the deadline, for a response that lasts for as long as the VM.
    pub(crate) fn remove_deadline(&mut self) {
        match self {
            Self::Socket(stream) => stream.remove_deadline(),
            #[cfg(feature = "tls")]
            Self::Remote(stream) => stream.sock.remove_deadline(),
        }
    }

    /// Returns the connection as a Unix socket in blocking mode, after an upgrade to another
    /// protocol.
    pub(crate) fn into_unix_stream(self) -> io::Result<UnixStream> {
        match self {
            Self::Socket(stream) => stream.into_blocking(),
            #[cfg(feature = "tls")]
            Self::Remote(stream) => tls_relay::start(*stream),
        }
    }
}

impl Read for Connection {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Socket(stream) => stream.read(buffer),
            #[cfg(feature = "tls")]
            Self::Remote(stream) => stream.read(buffer),
        }
    }
}
