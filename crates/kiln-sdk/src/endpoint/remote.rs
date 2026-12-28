//! TLS connections to `kiln expose` or a gateway on another host.

use std::io::{self, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;

use kiln_tls::{ClientCredentials, CredentialsError, set_tcp_options};
use rustls::{ClientConfig, ClientConnection, StreamOwned};
use thiserror::Error;

use super::remote_address::RemoteAddress;
use super::tcp_connection::connect_to_any;
use super::token_credentials::{AccessToken, TokenCredentials};
use crate::timed_stream::{Limits, TimedStream};

/// A TLS connection with a deadline.
pub(crate) type TlsStream = StreamOwned<ClientConnection, TimedStream<TcpStream>>;

/// Why there is no client for a VM on another host.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum RemoteError {
    /// The address is neither a host with a port nor a URL.
    #[error(
        "`{0}` is neither an address such as `10.0.0.2:7443` nor a URL such as \
         `https://gateway.example/team`"
    )]
    InvalidAddress(String),
    /// The address has a part that could contain a secret. The error does not contain the address.
    #[error("the address of a remote VM must not contain a user name, a query or a fragment")]
    UnexpectedPart,
    /// The access token is empty, or contains an invalid character.
    #[error("the access token is empty or contains a character that is not allowed in a token")]
    InvalidToken,
    /// The operating system has no list of authorities, and the credentials name none.
    #[error("this host has no list of certificate authorities")]
    NoHostAuthority,
    /// The credentials cannot be used.
    #[error(transparent)]
    Credentials(#[from] CredentialsError),
}

/// A `kiln expose` or a gateway on another host.
#[derive(Clone, Debug)]
pub(crate) struct RemoteHost {
    /// The address.
    address: RemoteAddress,
    /// The TLS configuration.
    config: Arc<ClientConfig>,
    /// The access token, unless the client has a certificate. It is only sent to this host.
    token: Option<AccessToken>,
}

impl RemoteHost {
    /// Reads the certificate of the client for a host.
    pub(crate) fn new(address: &str, credentials: &ClientCredentials) -> Result<Self, RemoteError> {
        Ok(Self {
            address: RemoteAddress::parse(address)?,
            config: Arc::new(credentials.client_config()?),
            token: None,
        })
    }

    /// Returns a host that identifies the client by an access token.
    pub(crate) fn with_token(
        address: &str,
        credentials: &TokenCredentials,
    ) -> Result<Self, RemoteError> {
        Ok(Self {
            address: RemoteAddress::parse(address)?,
            token: Some(AccessToken::parse(&credentials.token)?),
            config: Arc::new(credentials.client_config()?),
        })
    }

    /// Returns the host and the port.
    pub(crate) fn address(&self) -> &str {
        &self.address.host_and_port
    }

    /// Returns the start of a request: its first line, and the headers for this host.
    pub(super) fn request_start(&self, method: &str, path: &str) -> String {
        let RemoteAddress {
            host_header,
            base_path,
            ..
        } = &self.address;
        let authorization = self.token.as_ref().map(AccessToken::header);
        let authorization = authorization.unwrap_or_default();
        format!("{method} {base_path}{path} HTTP/1.1\r\nHost: {host_header}\r\n{authorization}")
    }

    /// Opens a connection, and verifies the certificate of the host.
    ///
    /// The host verifies the certificate of this client after that. A client that it refuses
    /// learns that from its first read, as TLS 1.3 specifies.
    pub(super) fn connect(&self, limits: Limits) -> io::Result<TlsStream> {
        let stream = connect_to_any(self.address().to_socket_addrs()?, &limits)?;
        set_tcp_options(&stream)?;
        let mut stream = TimedStream::new(stream, limits);
        let tls = ClientConnection::new(Arc::clone(&self.config), self.address.name.clone());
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
