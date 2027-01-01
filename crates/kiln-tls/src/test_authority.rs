//! A certificate authority for tests, and clients with its certificates.
#![expect(
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

use std::fs;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, ServerConfig, StreamOwned};

use crate::credentials::cryptography;
use crate::{ClientCredentials, HostCredentials};

/// The name of the host in its certificate.
const HOST: &str = "kiln.test";

/// The address of the host in its certificate.
const ADDRESS: &str = "127.0.0.1";

/// Signs certificates.
#[derive(Debug)]
pub struct TestAuthority {
    /// What it signs with.
    issuer: Issuer<'static, KeyPair>,
    /// Its own certificate, as PEM.
    certificate: String,
}

/// A certificate that an authority has signed, and its key, both as PEM.
#[derive(Clone, Debug)]
pub struct TestIdentity {
    /// The certificate.
    pub certificate: String,
    /// The key.
    pub key: String,
}

impl Default for TestAuthority {
    fn default() -> Self {
        let key = KeyPair::generate().unwrap();
        let mut parameters = CertificateParams::default();
        parameters.distinguished_name = named("Kiln test authority");
        parameters.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        parameters.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let certificate = parameters.self_signed(&key).unwrap().pem();
        Self {
            issuer: Issuer::new(parameters, key),
            certificate,
        }
    }
}

impl TestAuthority {
    /// Returns a new certificate, for a host or a client. It has the extensions that RFC 5280
    /// requires, without which some clients refuse it.
    #[must_use]
    pub fn sign(&self) -> TestIdentity {
        let key = KeyPair::generate().unwrap();
        let names = [HOST.to_owned(), ADDRESS.to_owned()];
        let mut parameters = CertificateParams::new(names).unwrap();
        parameters.distinguished_name = named(HOST);
        parameters.is_ca = IsCa::ExplicitNoCa;
        parameters.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        parameters.extended_key_usages = vec![
            ExtendedKeyUsagePurpose::ServerAuth,
            ExtendedKeyUsagePurpose::ClientAuth,
        ];
        parameters.use_authority_key_identifier_extension = true;
        TestIdentity {
            certificate: parameters.signed_by(&key, &self.issuer).unwrap().pem(),
            key: key.serialize_pem(),
        }
    }

    /// Writes the credentials of a host to a directory. The host accepts the clients of this
    /// authority.
    #[must_use]
    pub fn write_host_credentials(&self, directory: &Path) -> HostCredentials {
        let identity = self.sign();
        HostCredentials {
            certificate: write(directory, "host.pem", &identity.certificate),
            key: write(directory, "host.key", &identity.key),
            client_authority: write(directory, "clients.pem", &self.certificate),
        }
    }

    /// Writes the credentials of a client to a directory. The client accepts the hosts of this
    /// authority.
    #[must_use]
    pub fn write_client_credentials(&self, directory: &Path) -> ClientCredentials {
        let identity = self.sign();
        ClientCredentials {
            certificate: write(directory, "client.pem", &identity.certificate),
            key: write(directory, "client.key", &identity.key),
            host_authority: write(directory, "hosts.pem", &self.certificate),
        }
    }

    /// Writes the certificate of this authority to a directory, as a list of trusted authorities.
    /// Returns its path.
    #[must_use]
    pub fn write_bundle(&self, directory: &Path) -> PathBuf {
        write(directory, "authorities.pem", &self.certificate)
    }

    /// Returns the configuration of a public server, which accepts clients without a certificate.
    #[must_use]
    pub fn public_server_config(&self) -> ServerConfig {
        let identity = self.sign();
        let certificate = CertificateDer::from_pem_slice(identity.certificate.as_bytes());
        let key = PrivateKeyDer::from_pem_slice(identity.key.as_bytes());
        ServerConfig::builder_with_provider(cryptography())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate.unwrap()], key.unwrap())
            .unwrap()
    }

    /// Connects to a host with a certificate of this authority, as a client that has this
    /// one, or none. Nothing is sent before the client writes something.
    #[must_use]
    pub fn connect(
        &self,
        address: SocketAddr,
        identity: Option<&TestIdentity>,
    ) -> StreamOwned<ClientConnection, TcpStream> {
        let mut authorities = RootCertStore::empty();
        let certificate = CertificateDer::from_pem_slice(self.certificate.as_bytes());
        authorities.add(certificate.unwrap()).unwrap();
        let config = ClientConfig::builder_with_provider(cryptography())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(authorities);
        let config = match identity {
            Some(identity) => {
                let certificate = CertificateDer::from_pem_slice(identity.certificate.as_bytes());
                let key = PrivateKeyDer::from_pem_slice(identity.key.as_bytes());
                let certificates = vec![certificate.unwrap()];
                config.with_client_auth_cert(certificates, key.unwrap())
            }
            None => Ok(config.with_no_client_auth()),
        };
        let host = ServerName::try_from(HOST).unwrap();
        let tls = ClientConnection::new(Arc::new(config.unwrap()), host).unwrap();
        StreamOwned::new(tls, TcpStream::connect(address).unwrap())
    }
}

/// Returns the name of the owner of a certificate.
fn named(name: &str) -> DistinguishedName {
    let mut result = DistinguishedName::new();
    result.push(DnType::CommonName, name);
    result
}

/// Writes a file, and returns its path.
fn write(directory: &Path, name: &str, content: &str) -> PathBuf {
    let path = directory.join(name);
    fs::write(&path, content).unwrap();
    path
}
