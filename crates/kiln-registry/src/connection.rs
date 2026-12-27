//! A connection to a server, with or without TLS.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{CertificateError, ClientConfig, ClientConnection, StreamOwned};

use crate::error::{Cause, Failure, RegistryError};
use crate::proxy::ProxySetup;
use crate::url::{Origin, Scheme};

/// The time in which a server must accept a connection. A host can have several addresses, each of
/// which gets this time.
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);

/// The time in which a server must send or accept some bytes.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(30);

/// The requirements for TLS connections.
#[derive(Clone, Debug)]
pub(crate) enum TlsSetup {
    /// The host has a list of authorities.
    Ready(Arc<ClientConfig>),
    /// The authorities cannot be used, for this reason. Connections without TLS are still possible.
    Missing(String),
}

impl TlsSetup {
    /// Reads the authorities that the host trusts for all servers in one file, and those for the
    /// registry in others. Without any file, the host has none.
    pub(crate) fn new(bundle: Option<&Path>, for_registry: &[PathBuf]) -> Self {
        if bundle.is_none() && for_registry.is_empty() {
            return Self::Missing("this host has no list of certificate authorities".to_owned());
        }
        match kiln_tls::public_client_config(bundle, for_registry) {
            Ok(config) => Self::Ready(Arc::new(config)),
            Err(error) => Self::Missing(error.to_string()),
        }
    }
}

/// The way to all servers of a registry.
#[derive(Clone, Debug)]
pub(crate) struct ConnectionSetup {
    /// The requirements for TLS connections.
    pub(crate) tls: TlsSetup,
    /// The proxies.
    pub(crate) proxies: ProxySetup,
}

/// A connection to a server.
#[derive(Debug)]
pub(crate) enum Connection {
    /// Without TLS.
    Plain(TcpStream),
    /// With TLS.
    Encrypted(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Connection {
    /// Connects to a server, and verifies its certificate.
    pub(crate) fn open(origin: &Origin, setup: &ConnectionSetup) -> Result<Self, Failure> {
        let failed = |reason: String| Failure {
            error: RegistryError::NotReachable {
                host: origin.to_string(),
                reason,
            },
            cause: Cause::Connection,
        };
        let stream = match setup.proxies.proxy_for(origin).map_err(failed)? {
            None => connect(origin).map_err(|error| failed(description(&error)))?,
            Some(proxy) => {
                let tunnel = connect(&proxy.origin).and_then(|mut stream| {
                    proxy.open_tunnel(&mut stream, origin)?;
                    Ok(stream)
                });
                tunnel.map_err(|error| {
                    failed(format!("proxy {}: {}", proxy.origin, description(&error)))
                })?
            }
        };
        let config = match (origin.scheme, &setup.tls) {
            (Scheme::Http, _) => return Ok(Self::Plain(stream)),
            (Scheme::Https, TlsSetup::Ready(config)) => Arc::clone(config),
            (Scheme::Https, TlsSetup::Missing(reason)) => return Err(failed(reason.clone())),
        };
        let encrypted = encrypt(stream, origin, config);
        encrypted.map_err(|error| failed(description(&error)))
    }
}

/// Connects to a server, and limits the time of all later transfers.
fn connect(origin: &Origin) -> io::Result<TcpStream> {
    let stream = connect_to_any(origin)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(TRANSFER_TIMEOUT))?;
    stream.set_write_timeout(Some(TRANSFER_TIMEOUT))?;
    Ok(stream)
}

/// Connects to the first address of a server that accepts a connection.
fn connect_to_any(origin: &Origin) -> io::Result<TcpStream> {
    let addresses = (origin.host.as_str(), origin.port).to_socket_addrs();
    let addresses = addresses.map_err(|_| {
        // The text of the C library does not say more, and contains a number.
        io::Error::new(
            ErrorKind::NotFound,
            "the name of the host cannot be resolved",
        )
    })?;
    let mut result = Err(io::Error::other("the host has no address"));
    for address in addresses {
        result = TcpStream::connect_timeout(&address, CONNECTION_TIMEOUT);
        if result.is_ok() {
            break;
        }
    }
    result
}

/// Performs the TLS handshake.
fn encrypt(
    mut stream: TcpStream,
    origin: &Origin,
    config: Arc<ClientConfig>,
) -> io::Result<Connection> {
    let name = ServerName::try_from(origin.host.clone()).map_err(io::Error::other)?;
    let mut tls = ClientConnection::new(config, name).map_err(io::Error::other)?;
    while tls.is_handshaking() {
        tls.complete_io(&mut stream)?;
    }
    let stream = StreamOwned::new(tls, stream);
    Ok(Connection::Encrypted(Box::new(stream)))
}

/// Describes an error for a user.
fn description(error: &io::Error) -> String {
    let tls = error.get_ref();
    let tls = tls.and_then(|error| error.downcast_ref::<rustls::Error>());
    match tls {
        // The signature is wrong if another authority has the same name.
        Some(rustls::Error::InvalidCertificate(
            CertificateError::UnknownIssuer | CertificateError::BadSignature,
        )) => "this host does not trust the authority that has signed the certificate".to_owned(),
        Some(rustls::Error::InvalidMessage(_)) => "the server does not use TLS".to_owned(),
        _ if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            "the server does not respond".to_owned()
        }
        _ => error.to_string(),
    }
}

impl Read for Connection {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let result = match self {
            Self::Plain(stream) => stream.read(bytes),
            Self::Encrypted(stream) => stream.read(bytes),
        };
        result.map_err(with_description)
    }
}

impl Write for Connection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let result = match self {
            Self::Plain(stream) => stream.write(bytes),
            Self::Encrypted(stream) => stream.write(bytes),
        };
        result.map_err(with_description)
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(stream) => stream.flush(),
            Self::Encrypted(stream) => stream.flush(),
        }
    }
}

/// Replaces the text for a timeout, which Linux reports as a file that is not ready.
fn with_description(error: io::Error) -> io::Error {
    match error.kind() {
        ErrorKind::WouldBlock => io::Error::new(ErrorKind::TimedOut, description(&error)),
        _ => error,
    }
}
