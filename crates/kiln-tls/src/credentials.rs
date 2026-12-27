//! Credentials of a host and of a client, as PEM files.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustls::client::Resumption;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{NoServerSessionStorage, WebPkiClientVerifier};
use rustls::version::TLS13;
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use thiserror::Error;

/// The application protocol in the TLS handshake, which some HTTP clients require.
pub(crate) const APPLICATION_PROTOCOL: &[u8] = b"http/1.1";

/// The PEM files of a host that serves the API.
#[derive(Clone, Debug)]
pub struct HostCredentials {
    /// The certificate chain of the host, starting with the host's own certificate.
    pub certificate: PathBuf,
    /// The private key of the host's certificate.
    pub key: PathBuf,
    /// The certificates of the authorities that sign client certificates. Every client with such a
    /// certificate has full access to the API.
    pub client_authority: PathBuf,
}

/// The PEM files of a client of the API.
#[derive(Clone, Debug)]
pub struct ClientCredentials {
    /// The certificate chain of the client, starting with the client's own certificate.
    pub certificate: PathBuf,
    /// The private key of the client's certificate.
    pub key: PathBuf,
    /// The certificates of the authorities that sign host certificates. The client trusts no other
    /// authority, not even those of the operating system.
    pub host_authority: PathBuf,
}

/// Why credentials cannot be used.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CredentialsError {
    /// A file cannot be read, or does not contain the expected item.
    #[error("cannot read {what} from {}: {source}", path.display())]
    NotRead {
        /// The expected item.
        what: &'static str,
        /// The path of the file.
        path: PathBuf,
        /// The cause.
        source: pem::Error,
    },
    /// The key does not belong to the certificate, or its algorithm is not supported.
    #[error("cannot use the certificate in {} with the key in {}: {source}",
        certificate.display(), key.display())]
    Unusable {
        /// The path of the certificate.
        certificate: PathBuf,
        /// The path of the key.
        key: PathBuf,
        /// The cause.
        source: rustls::Error,
    },
    /// The certificate of an authority is invalid.
    #[error("cannot use the authority in {}: {source}", path.display())]
    UnusableAuthority {
        /// The path of the file.
        path: PathBuf,
        /// The cause.
        source: rustls::Error,
    },
}

impl HostCredentials {
    /// Reads the files, and returns the TLS configuration of the host. The host requires a
    /// certificate from each client.
    ///
    /// # Errors
    ///
    /// Fails if a file cannot be read, or the certificates and the key do not fit together.
    pub fn server_config(&self) -> Result<ServerConfig, CredentialsError> {
        let identity = Identity::read(&self.certificate, &self.key)?;
        let path = &self.client_authority;
        let authorities = Arc::new(read_authorities(path)?);
        let verifier = WebPkiClientVerifier::builder_with_provider(authorities, cryptography());
        let verifier = verifier.build().map_err(|error| {
            let source = rustls::Error::General(error.to_string());
            unusable_authority(path, source)
        })?;
        let config = ServerConfig::builder_with_provider(cryptography())
            .with_protocol_versions(&[&TLS13])
            .map(|config| config.with_client_cert_verifier(verifier))
            .and_then(|config| config.with_single_cert(identity.certificates, identity.key));
        let mut config = config.map_err(|source| unusable(&self.certificate, &self.key, source))?;
        config.alpn_protocols = vec![APPLICATION_PROTOCOL.to_vec()];
        // A resumed session does not present the certificate again, which may have expired since.
        config.session_storage = Arc::new(NoServerSessionStorage {});
        config.send_tls13_tickets = 0;
        Ok(config)
    }
}

impl ClientCredentials {
    /// Reads the files, and returns the TLS configuration of the client.
    ///
    /// # Errors
    ///
    /// Fails if a file cannot be read, or the certificate and the key do not fit together.
    pub fn client_config(&self) -> Result<ClientConfig, CredentialsError> {
        let identity = Identity::read(&self.certificate, &self.key)?;
        let authorities = read_authorities(&self.host_authority)?;
        let config = ClientConfig::builder_with_provider(cryptography())
            .with_protocol_versions(&[&TLS13])
            .map(|config| config.with_root_certificates(authorities))
            .and_then(|config| config.with_client_auth_cert(identity.certificates, identity.key));
        let mut config = config.map_err(|source| unusable(&self.certificate, &self.key, source))?;
        config.alpn_protocols = vec![APPLICATION_PROTOCOL.to_vec()];
        // The host does not resume sessions.
        config.resumption = Resumption::disabled();
        Ok(config)
    }
}

/// The certificate of one end, and its key.
struct Identity {
    /// The certificate chain.
    certificates: Vec<CertificateDer<'static>>,
    /// The private key of the first certificate.
    key: PrivateKeyDer<'static>,
}

impl Identity {
    /// Reads both files.
    fn read(certificate: &Path, key: &Path) -> Result<Self, CredentialsError> {
        Ok(Self {
            certificates: read_certificates(certificate)?,
            key: PrivateKeyDer::from_pem_file(key)
                .map_err(|source| not_read("a private key", key, source))?,
        })
    }
}

/// Returns the algorithms that both ends may use.
#[expect(
    deprecated,
    reason = "the provider has no post-quantum key exchange, which decision 0046 accepts for now"
)]
pub(crate) fn cryptography() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Reads the certificates of authorities.
fn read_authorities(path: &Path) -> Result<RootCertStore, CredentialsError> {
    let mut authorities = RootCertStore::empty();
    for certificate in read_certificates(path)? {
        let added = authorities.add(certificate);
        added.map_err(|source| unusable_authority(path, source))?;
    }
    Ok(authorities)
}

/// Reads all certificates in a file, of which there must be at least one.
pub(crate) fn read_certificates(
    path: &Path,
) -> Result<Vec<CertificateDer<'static>>, CredentialsError> {
    let certificates = CertificateDer::pem_file_iter(path).and_then(Iterator::collect);
    match certificates {
        Ok(certificates) if Vec::is_empty(&certificates) => Err(pem::Error::NoItemsFound),
        result => result,
    }
    .map_err(|source| not_read("a certificate", path, source))
}

/// Returns the error for a file without the expected item.
fn not_read(what: &'static str, path: &Path, source: pem::Error) -> CredentialsError {
    CredentialsError::NotRead {
        what,
        path: path.to_owned(),
        source,
    }
}

/// Returns the error for a certificate and a key that do not fit together.
fn unusable(certificate: &Path, key: &Path, source: rustls::Error) -> CredentialsError {
    CredentialsError::Unusable {
        certificate: certificate.to_owned(),
        key: key.to_owned(),
        source,
    }
}

/// Returns the error for an authority with an invalid certificate.
pub(crate) fn unusable_authority(path: &Path, source: rustls::Error) -> CredentialsError {
    CredentialsError::UnusableAuthority {
        path: path.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests;
