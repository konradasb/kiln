//! Tests of credentials: files that are not usable, and handshakes between both ends.

mod strict_verification;

use std::fs;

use kiln_test_files::TestDirectory;
use rustls::pki_types::ServerName;
use rustls::{ClientConnection, HandshakeKind, ServerConnection};

use super::*;
use crate::TestAuthority;

/// Performs a handshake between both ends.
fn shake_hands(host: &HostCredentials, client: &ClientCredentials) -> Result<(), rustls::Error> {
    let host = Arc::new(host.server_config().unwrap());
    let client = Arc::new(client.client_config().unwrap());
    exchange(&host, &client).map(drop)
}

/// Exchanges messages in memory until the handshake is complete on both ends. Returns the
/// connection of the host.
fn exchange(
    host: &Arc<ServerConfig>,
    client: &Arc<ClientConfig>,
) -> Result<ServerConnection, rustls::Error> {
    let name = ServerName::try_from("127.0.0.1").unwrap();
    let mut client = ClientConnection::new(Arc::clone(client), name).unwrap();
    let mut host = ServerConnection::new(Arc::clone(host)).unwrap();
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
    Ok(host)
}

#[test]
fn both_ends_accept_certificates_of_their_authority_only() {
    let directory = TestDirectory::new("credentials");
    let authority = TestAuthority::default();
    let host = authority.write_host_credentials(&directory);
    let client = authority.write_client_credentials(&directory);
    shake_hands(&host, &client).unwrap();

    let other_directory = TestDirectory::new("credentials");
    let other = TestAuthority::default();
    let other_host = other.write_host_credentials(&other_directory);
    let other_client = other.write_client_credentials(&other_directory);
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

/// A resumed session would not show whether the certificate is still valid.
#[test]
fn every_connection_presents_the_certificate_of_the_client() {
    let directory = TestDirectory::new("credentials");
    let authority = TestAuthority::default();
    let host = authority.write_host_credentials(&directory);
    let host = Arc::new(host.server_config().unwrap());
    let client = authority.write_client_credentials(&directory);
    let mut client = client.client_config().unwrap();
    client.resumption = Resumption::default();
    let client = Arc::new(client);
    for _ in 0..2 {
        let connection = exchange(&host, &client).unwrap();
        assert_eq!(connection.handshake_kind(), Some(HandshakeKind::Full));
        assert_eq!(connection.alpn_protocol(), Some(&b"http/1.1"[..]));
    }
}

#[test]
fn unusable_files_are_named() {
    let directory = TestDirectory::new("credentials");
    let authority = TestAuthority::default();
    let good = authority.write_host_credentials(&directory);
    let client = authority.write_client_credentials(&directory);
    let write = |name: &str, content: &str| {
        let path = directory.join(name);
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
    credentials.key = directory.join("missing");
    assert!(error(&credentials).starts_with("cannot read a private key from "));
    credentials.key = write("other.key", &authority.sign().key);
    assert!(error(&credentials).starts_with("cannot use the certificate in "));
    let mut credentials = good.clone();
    credentials.client_authority = write("empty", "");
    assert!(error(&credentials).starts_with("cannot read a certificate from "));

    let error = |credentials: &ClientCredentials| {
        let config = credentials.client_config();
        config.map(drop).unwrap_err().to_string()
    };
    let mut credentials = client.clone();
    let invalid = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    credentials.host_authority = write("invalid", invalid);
    assert!(error(&credentials).starts_with("cannot use the authority in "));
    let mut credentials = client;
    credentials.key = good.key;
    assert!(error(&credentials).starts_with("cannot use the certificate in "));
}
