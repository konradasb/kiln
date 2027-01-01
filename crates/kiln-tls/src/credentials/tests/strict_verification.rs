//! Checks of certificates against the rules of RFC 5280, which `rustls` does not enforce.
//!
//! Python rejects certificates that violate them since version 3.13, with the same check of
//! OpenSSL as here. The checks with OpenSSL report that they are skipped on a host without it.

use std::process::{Command, Output};

use super::*;

/// The guide with the commands that create certificates.
const GUIDE: &str = include_str!("../../../../../docs/remote-access.md");

/// The names of the program. macOS has `LibreSSL` in its search path, which checks less.
const PROGRAMS: [&str; 2] = ["openssl", "/opt/homebrew/opt/openssl/bin/openssl"];

/// The object identifiers of the extensions that RFC 5280 requires, as in a certificate.
const KEY_USAGE: [u8; 5] = [6, 3, 0x55, 0x1d, 15];
const BASIC_CONSTRAINTS: [u8; 5] = [6, 3, 0x55, 0x1d, 19];
const SUBJECT_KEY_IDENTIFIER: [u8; 5] = [6, 3, 0x55, 0x1d, 14];
const AUTHORITY_KEY_IDENTIFIER: [u8; 5] = [6, 3, 0x55, 0x1d, 35];

/// Runs a program, and returns its output if it exists.
fn output(program: &str, arguments: &[&str], directory: &Path) -> Option<Output> {
    let mut command = Command::new(program);
    command.args(arguments).current_dir(directory).output().ok()
}

/// Returns the first OpenSSL with the check, if the host has one.
fn openssl(directory: &Path) -> Option<&'static str> {
    PROGRAMS.into_iter().find(|program| {
        let version = output(program, &["version"], directory);
        let version = version.map(|output| String::from_utf8_lossy(&output.stdout).into_owned());
        version.is_some_and(|version| {
            let number = version.strip_prefix("OpenSSL ");
            let major = number.and_then(|number| number.split('.').next());
            major.is_some_and(|major| major.parse::<u32>().is_ok_and(|major| major >= 3))
        })
    })
}

/// Checks the certificates of a host and of a client.
fn check(host: &HostCredentials, client: &ClientCredentials, directory: &Path) {
    shake_hands(host, client).unwrap();
    for (certificate, authority, purpose) in [
        (&host.certificate, &client.host_authority, "sslserver"),
        (&client.certificate, &host.client_authority, "sslclient"),
    ] {
        let has = |path: &Path, extension: [u8; 5]| {
            let certificates = read_certificates(path).unwrap();
            certificates[0].windows(5).any(|bytes| bytes == extension)
        };
        for extension in [KEY_USAGE, BASIC_CONSTRAINTS] {
            assert!(has(authority, extension), "{extension:?}");
            assert!(has(certificate, extension), "{extension:?}");
        }
        assert!(has(authority, SUBJECT_KEY_IDENTIFIER));
        assert!(has(certificate, AUTHORITY_KEY_IDENTIFIER));

        let Some(openssl) = openssl(directory) else {
            eprintln!("skipped a check: this host has no OpenSSL 3 or later");
            continue;
        };
        let paths = [authority, certificate].map(|path| path.to_str().unwrap());
        let [authority, certificate] = paths;
        let options = ["verify", "-x509_strict", "-purpose", purpose, "-CAfile"];
        let arguments = [&options[..], &[authority, certificate]].concat();
        let result = output(openssl, &arguments, directory).unwrap();
        assert!(result.status.success(), "{result:?}");
    }
}

#[test]
fn certificates_for_tests_satisfy_the_rules() {
    let directory = TestDirectory::new("strict-verification");
    let authority = TestAuthority::default();
    let host = authority.write_host_credentials(&directory);
    let client = authority.write_client_credentials(&directory);
    check(&host, &client, &directory);
}

/// The commands also work with `LibreSSL`, which a Mac has in its search path.
#[test]
fn certificates_of_the_guide_satisfy_the_rules() {
    let (_, section) = GUIDE.split_once("\n## Certificates\n").unwrap();
    let (_, commands) = section.split_once("```sh\n").unwrap();
    let (commands, _) = commands.split_once("```").unwrap();
    let commands = commands.replace("IP:10.0.0.2", "IP:127.0.0.1");
    let directory = TestDirectory::new("strict-verification");
    if output("openssl", &["version"], &directory).is_none() {
        eprintln!("skipped: this host has no `openssl`");
        return;
    }
    let result = output("sh", &["-e", "-c", &commands], &directory).unwrap();
    assert!(result.status.success(), "{result:?}");
    let path = |name: &str| directory.join(name);
    let host = HostCredentials {
        certificate: path("host.pem"),
        key: path("host.key"),
        client_authority: path("clients.pem"),
    };
    let client = ClientCredentials {
        certificate: path("client.pem"),
        key: path("client.key"),
        host_authority: path("clients.pem"),
    };
    check(&host, &client, &directory);
}
