//! TLS configuration for a client of public servers.
//!
//! The authorities are those of the host, because its administrator can add the authority of a
//! private server there. A list in the program would be out of date after some years.

use std::env;
use std::path::{Path, PathBuf};

use rustls::version::TLS13;
use rustls::{ClientConfig, RootCertStore};

use crate::credentials::{
    APPLICATION_PROTOCOL, CredentialsError, cryptography, read_certificates, unusable_authority,
};

/// The environment variable with the path of another file. OpenSSL and Go use it too.
const BUNDLE_VARIABLE: &str = "SSL_CERT_FILE";

/// The files with the authorities of a host, one of which every common distribution has.
const BUNDLES: [&str; 5] = [
    // Debian, Ubuntu, Arch Linux, Gentoo and Alpine.
    "/etc/ssl/certs/ca-certificates.crt",
    // Fedora and Red Hat Enterprise Linux.
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    // openSUSE.
    "/etc/ssl/ca-bundle.pem",
    // Alpine without the package `ca-certificates`.
    "/etc/ssl/cert.pem",
];

/// Returns the file with the authorities that this host trusts, unless there is none. The
/// environment variable `SSL_CERT_FILE` selects another file.
#[must_use]
pub fn certificate_bundle() -> Option<PathBuf> {
    let selected = env::var_os(BUNDLE_VARIABLE).filter(|path| !path.is_empty());
    if let Some(path) = selected {
        return Some(path.into());
    }
    let mut bundles = BUNDLES.into_iter().map(PathBuf::from);
    bundles.find(|path| path.is_file())
}

/// Returns the configuration of a client without a certificate. It trusts the authorities in the
/// file `bundle` and in the additional files.
///
/// # Errors
///
/// Fails if a file cannot be read, or contains no usable certificate.
///
/// # Panics
///
/// Never panics: the cryptography of this crate supports TLS 1.3.
pub fn public_client_config(
    bundle: Option<&Path>,
    additional: &[PathBuf],
) -> Result<ClientConfig, CredentialsError> {
    let mut authorities = RootCertStore::empty();
    for file in bundle
        .into_iter()
        .chain(additional.iter().map(PathBuf::as_path))
    {
        // Some hosts have an old certificate that is invalid today. It must not disable the others.
        let certificates = read_certificates(file)?;
        let (usable, _) = authorities.add_parsable_certificates(certificates);
        if usable == 0 {
            let source = rustls::Error::General("no certificate is valid".to_owned());
            return Err(unusable_authority(file, source));
        }
    }
    #[expect(
        clippy::expect_used,
        reason = "the provider is constant and supports TLS 1.3"
    )]
    let config = ClientConfig::builder_with_provider(cryptography())
        .with_protocol_versions(&[&TLS13])
        .expect("the provider supports TLS 1.3");
    let mut config = config
        .with_root_certificates(authorities)
        .with_no_client_auth();
    config.alpn_protocols = vec![APPLICATION_PROTOCOL.to_vec()];
    Ok(config)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use kiln_test_files::TestDirectory;

    use super::*;
    use crate::TestAuthority;

    #[test]
    fn an_invalid_authority_does_not_disable_the_others() {
        let directory = TestDirectory::new("public");
        let valid = TestAuthority::default().write_bundle(&directory);
        let invalid = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        let mixed = directory.join("mixed.pem");
        fs::write(&mixed, fs::read_to_string(&valid).unwrap() + invalid).unwrap();
        let config = public_client_config(Some(&mixed), &[valid]).unwrap();
        assert_eq!(config.alpn_protocols, [b"http/1.1"]);

        // A file without any valid certificate is probably a mistake.
        let only_invalid = directory.join("invalid.pem");
        fs::write(&only_invalid, invalid).unwrap();
        let error = public_client_config(Some(&mixed), &[only_invalid]).unwrap_err();
        assert!(
            matches!(error, CredentialsError::UnusableAuthority { .. }),
            "{error}"
        );
    }
}
