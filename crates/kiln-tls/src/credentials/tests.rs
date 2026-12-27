//! Tests of credentials: files that are not usable, and handshakes between both ends.

use std::sync::atomic::{AtomicU32, Ordering};
use std::{env, fs, process};

use rustls::pki_types::ServerName;
use rustls::{ClientConnection, ServerConnection};

use super::*;
use crate::TestAuthority;

/// A directory that is removed with the test.
struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("kiln-credentials-{}-{number}", process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

/// Exchanges messages in memory until the handshake is complete on both ends.
fn shake_hands(host: &HostCredentials, client: &ClientCredentials) -> Result<(), rustls::Error> {
    let name = ServerName::try_from("127.0.0.1").unwrap();
    let mut client =
        ClientConnection::new(Arc::new(client.client_config().unwrap()), name).unwrap();
    let mut host = ServerConnection::new(Arc::new(host.server_config().unwrap())).unwrap();
    while client.is_handshaking() || host.is_handshaking() {
        let mut message = Vec::new();
        while client.wants_write() {
            client.write_tls(&mut message).unwrap();
        }
        host.read_tls(&mut &message[..]).unwrap();
        host.process_new_packets()?;
        message.clear();
        while host.wants_write() {
            host.write_tls(&mut message).unwrap();
        }
        client.read_tls(&mut &message[..]).unwrap();
        client.process_new_packets()?;
    }
    Ok(())
}

#[test]
fn both_ends_accept_certificates_of_their_authority_only() {
    let directory = Directory::new();
    let authority = TestAuthority::default();
    let host = authority.write_host_credentials(&directory.0);
    let client = authority.write_client_credentials(&directory.0);
    shake_hands(&host, &client).unwrap();

    let other_directory = Directory::new();
    let other = TestAuthority::default();
    let other_host = other.write_host_credentials(&other_directory.0);
    let other_client = other.write_client_credentials(&other_directory.0);
    let foreign_host = shake_hands(&other_host, &client).unwrap_err();
    assert!(
        matches!(foreign_host, rustls::Error::InvalidCertificate(_)),
        "{foreign_host}"
    );
    // This client trusts the host, but its own certificate is from another authority.
    let foreign_client = ClientCredentials {
        host_authority: client.host_authority,
        ..other_client
    };
    let foreign_client = shake_hands(&host, &foreign_client).unwrap_err();
    assert!(
        matches!(foreign_client, rustls::Error::InvalidCertificate(_)),
        "{foreign_client}"
    );
}

#[test]
fn unusable_files_are_named() {
    let directory = Directory::new();
    let authority = TestAuthority::default();
    let good = authority.write_host_credentials(&directory.0);
    let client = authority.write_client_credentials(&directory.0);
    let write = |name: &str, content: &str| {
        let path = directory.0.join(name);
        fs::write(&path, content).unwrap();
        path
    };
    let error = |credentials: &HostCredentials| {
        let config = credentials.server_config();
        config.map(drop).unwrap_err().to_string()
    };

    let mut credentials = good.clone();
    credentials.certificate.clone_from(&good.key);
    assert!(error(&credentials).starts_with("cannot read a certificate from "));
    let mut credentials = good.clone();
    credentials.key = directory.0.join("missing");
    assert!(error(&credentials).starts_with("cannot read a private key from "));
    credentials.key = write("other.key", &authority.sign().key);
    assert!(error(&credentials).starts_with("cannot use the certificate in "));
    let mut credentials = good.clone();
    credentials.client_authority = write("empty", "");
    assert!(error(&credentials).starts_with("cannot read a certificate from "));

    let client = ClientCredentials {
        key: good.key,
        ..client
    };
    let error = client.client_config().map(drop).unwrap_err().to_string();
    assert!(
        error.starts_with("cannot use the certificate in "),
        "{error}"
    );
}
