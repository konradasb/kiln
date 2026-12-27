//! TLS connections to `kiln expose` on another host.

use std::io::{self, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;

use kiln_tls::{ClientCredentials, CredentialsError, set_tcp_options};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};
use thiserror::Error;

use super::tcp_connection::connect_to_any;
use crate::timed_stream::{Limits, TimedStream};

/// A TLS connection with a deadline.
pub(crate) type TlsStream = StreamOwned<ClientConnection, TimedStream<TcpStream>>;

/// Why there is no client for a VM on another host.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum RemoteError {
    /// The address is not a host and a port.
    #[error("`{0}` is not an address such as `10.0.0.2:7443` or `host.example:7443`")]
    InvalidAddress(String),
    /// The credentials cannot be used.
    #[error(transparent)]
    Credentials(#[from] CredentialsError),
}

/// A `kiln expose` on another host.
#[derive(Clone, Debug)]
pub(crate) struct RemoteHost {
    /// The host, as a name or an IP address, and the port.
    address: String,
    /// The host in the form that its certificate must contain.
    name: ServerName<'static>,
    /// The TLS configuration.
    config: Arc<ClientConfig>,
}

impl RemoteHost {
    /// Reads the credentials for a host.
    pub(crate) fn new(
        address: String,
        credentials: &ClientCredentials,
    ) -> Result<Self, RemoteError> {
        let Some(name) = host_in(&address) else {
            return Err(RemoteError::InvalidAddress(address));
        };
        Ok(Self {
            address,
            name,
            config: Arc::new(credentials.client_config()?),
        })
    }

    /// Returns the address.
    pub(crate) fn address(&self) -> &str {
        &self.address
    }

    /// Opens a connection, and verifies the certificate of the host.
    ///
    /// The host verifies the certificate of this client after that. A client that it refuses
    /// learns that from its first read, as TLS 1.3 specifies.
    pub(super) fn connect(&self, limits: Limits) -> io::Result<TlsStream> {
        let stream = connect_to_any(self.address.to_socket_addrs()?, &limits)?;
        set_tcp_options(&stream)?;
        let mut stream = TimedStream::new(stream, limits);
        let tls = ClientConnection::new(Arc::clone(&self.config), self.name.clone());
        let mut tls = tls.map_err(io::Error::other)?;
        while tls.is_handshaking() {
            tls.complete_io(&mut stream)?;
        }
        Ok(StreamOwned::new(tls, stream))
    }
}

/// Encrypts bytes, and sends them.
pub(super) fn send(stream: &mut TlsStream, bytes: &[u8]) -> io::Result<()> {
    stream.write_all(bytes)?;
    stream.flush()
}

/// Returns the host in an address with a port, such as `10.0.0.2:7443` or `[2001:db8::2]:7443`.
fn host_in(address: &str) -> Option<ServerName<'static>> {
    let (host, port) = address.rsplit_once(':')?;
    port.parse::<u16>().ok()?;
    let host = match host.strip_prefix('[') {
        Some(host) => host.strip_suffix(']')?,
        // Without brackets, the last part of an IPv6 address would be taken for the port.
        None if host.contains(':') => return None,
        None => host,
    };
    ServerName::try_from(host.to_owned()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_has_a_host_and_a_port() {
        let valid = [
            ("10.0.0.2:7443", "10.0.0.2"),
            ("[2001:db8::2]:7443", "2001:db8::2"),
            ("host.example:1", "host.example"),
        ];
        for (address, host) in valid {
            let expected = ServerName::try_from(host).unwrap();
            assert_eq!(host_in(address), Some(expected), "{address}");
        }
        for invalid in [
            "",
            ":7443",
            "host.example",
            "host.example:",
            "host.example:65536",
            "2001:db8::2:7443",
            "[2001:db8::2:7443",
            "a host:7443",
        ] {
            assert_eq!(host_in(invalid), None, "{invalid}");
        }
    }
}
