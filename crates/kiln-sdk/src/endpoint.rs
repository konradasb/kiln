//! Where a VM serves its API, and connections to there.
//!
//! On the same host, that is a Unix socket. On another host, it is `kiln expose`, which forwards
//! the bytes between a TLS connection and that socket, or a gateway in front of many VMs. A
//! [`Connector`] of the program can provide any other transport, such as SSH. Requests and
//! responses are the same, but only a Unix socket can carry open files.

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

use std::io::{self, Read, Write};
use std::os::fd::BorrowedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(feature = "tls")]
use crate::timed_stream::is_cancellation;
use crate::timed_stream::{Limits, TimedStream};
use crate::{Connector, Error};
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
    /// A transport of the program to another host.
    Custom(Arc<dyn Connector>),
    /// A `kiln expose` or a gateway on another host.
    #[cfg(feature = "tls")]
    Remote(Arc<RemoteHost>),
}

/// A connection to an endpoint.
#[derive(Debug)]
pub(crate) enum Connection {
    /// A connection to a Unix socket.
    Socket(TimedStream<UnixStream>),
    /// A connection over a transport of the program.
    Custom(TimedStream<UnixStream>),
    /// A TLS connection.
    #[cfg(feature = "tls")]
    Remote(Box<TlsStream>),
}

impl Endpoint {
    /// Returns the Unix socket, if the VM is on this host.
    pub(crate) fn socket(&self) -> Option<&Path> {
        match self {
            Self::Socket(socket) => Some(socket),
            Self::Custom(_) => None,
            #[cfg(feature = "tls")]
            Self::Remote(_) => None,
        }
    }

    /// Returns the start of a request: its first line, and the headers that depend on the endpoint.
    /// The result can contain a secret.
    pub(crate) fn request_start(&self, method: &str, path: &str) -> String {
        match self {
            Self::Socket(_) | Self::Custom(_) => {
                format!("{method} {path} HTTP/1.1\r\nHost: kiln\r\n")
            }
            #[cfg(feature = "tls")]
            Self::Remote(host) => host.request_start(method, path),
        }
    }

    /// Opens a connection.
    pub(crate) fn connect(&self, limits: Limits) -> Result<Connection, Error> {
        match self {
            Self::Socket(socket) => match TimedStream::connect(socket, limits) {
                Ok(stream) => Ok(Connection::Socket(stream)),
                Err(source) => Err(Error::NotConnected {
                    socket: socket.clone(),
                    source,
                }),
            },
            Self::Custom(connector) => {
                let cancelled = limits.check_cancellation();
                cancelled.map_err(Error::of_connection)?;
                let stream = connector.connect(limits.deadline)?;
                let stream = TimedStream::over(stream, limits).map_err(Error::Interrupted)?;
                Ok(Connection::Custom(stream))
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

impl Connection {
    /// Sends a request with open files.
    pub(crate) fn send(&mut self, bytes: &[u8], files: &[BorrowedFd<'_>]) -> Result<(), Error> {
        let sent = match self {
            Self::Socket(stream) => stream.write_with_files(bytes, files),
            Self::Custom(_) if !files.is_empty() => return Err(Error::FilesNotSent),
            Self::Custom(stream) => stream.write_all(bytes),
            #[cfg(feature = "tls")]
            Self::Remote(_) if !files.is_empty() => return Err(Error::FilesNotSent),
            #[cfg(feature = "tls")]
            Self::Remote(stream) => remote::send(stream, bytes),
        };
        sent.map_err(Error::of_connection)
    }

    /// Removes the deadline, for a response that lasts for as long as the VM.
    pub(crate) fn remove_deadline(&mut self) {
        match self {
            Self::Socket(stream) | Self::Custom(stream) => stream.remove_deadline(),
            #[cfg(feature = "tls")]
            Self::Remote(stream) => stream.sock.remove_deadline(),
        }
    }

    /// Returns the connection as a Unix socket in blocking mode, after an upgrade to another
    /// protocol.
    pub(crate) fn into_unix_stream(self) -> io::Result<UnixStream> {
        match self {
            Self::Socket(stream) | Self::Custom(stream) => stream.into_blocking(),
            #[cfg(feature = "tls")]
            Self::Remote(stream) => tls_relay::start(*stream),
        }
    }
}

impl Read for Connection {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Socket(stream) | Self::Custom(stream) => stream.read(buffer),
            #[cfg(feature = "tls")]
            Self::Remote(stream) => stream.read(buffer),
        }
    }
}
