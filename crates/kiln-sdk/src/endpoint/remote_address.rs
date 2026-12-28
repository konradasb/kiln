//! Addresses of remote APIs.
//!
//! `kiln expose` serves one VM at a host and a port. A gateway serves many VMs at one host, and
//! distinguishes their processes by the path before that of the API. The address of the second kind
//! is a URL.

use rustls::pki_types::ServerName;

use super::RemoteError;

/// The start of a URL. An access token must not cross a network without TLS, so there is no other
/// scheme.
const SCHEME: &str = "https://";

/// The default port of a URL.
const DEFAULT_PORT: &str = "443";

/// The address of a remote API.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct RemoteAddress {
    /// The host, as a name or an IP address, and the port.
    pub(super) host_and_port: String,
    /// The value of the header `Host`, without the default port.
    pub(super) host_header: String,
    /// The host in the form that its certificate must contain.
    pub(super) name: ServerName<'static>,
    /// The path before that of the API. It is empty or starts with a slash, and never ends with
    /// one.
    pub(super) base_path: String,
}

impl RemoteAddress {
    /// Parses a host with a port, such as `10.0.0.2:7443`, or a URL, such as
    /// `https://gateway.example/team`.
    pub(super) fn parse(text: &str) -> Result<Self, RemoteError> {
        // The error must not contain the text, which may include a password or a token.
        if text.contains(['@', '?', '#']) {
            return Err(RemoteError::UnexpectedPart);
        }
        let address = match text.strip_prefix(SCHEME) {
            Some(rest) => Self::of_url(rest),
            None => Self::new(text, ""),
        };
        address.ok_or_else(|| RemoteError::InvalidAddress(text.to_owned()))
    }

    /// Parses the part of a URL after the scheme.
    fn of_url(rest: &str) -> Option<Self> {
        let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let path = path.strip_suffix('/').unwrap_or(path);
        if !path.split('/').skip(1).all(is_plain_segment) {
            return None;
        }
        let has_port = match host.rsplit_once(']') {
            Some((_, port)) => !port.is_empty(),
            None => host.contains(':'),
        };
        if has_port {
            Self::new(host, path)
        } else {
            Self::new(&format!("{host}:{DEFAULT_PORT}"), path)
        }
    }

    /// Returns an address with a port and a valid path.
    fn new(host_and_port: &str, base_path: &str) -> Option<Self> {
        let (host, port) = host_and_port.rsplit_once(':')?;
        port.parse::<u16>().ok()?;
        let host_header = if port == DEFAULT_PORT {
            host
        } else {
            host_and_port
        };
        let host = match host.strip_prefix('[') {
            Some(host) => host.strip_suffix(']')?,
            // Without brackets, the last part of an IPv6 address would be taken for the port.
            None if host.contains(':') => return None,
            None => host,
        };
        Some(Self {
            host_and_port: host_and_port.to_owned(),
            host_header: host_header.to_owned(),
            name: ServerName::try_from(host.to_owned()).ok()?,
            base_path: base_path.to_owned(),
        })
    }
}

/// Returns whether a segment of a path has the same meaning for every server: neither an encoded
/// character, nor a reference to another segment.
fn is_plain_segment(segment: &str) -> bool {
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte);
    !matches!(segment, "" | "." | "..") && segment.bytes().all(is_plain)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// Returns the host and the port, the header, the name and the path in an address.
    fn parts(text: &str) -> [String; 4] {
        let address = RemoteAddress::parse(text).unwrap();
        [
            address.host_and_port,
            address.host_header,
            address.name.to_str().into_owned(),
            address.base_path,
        ]
    }

    #[test]
    fn an_address_has_a_host_and_a_port() {
        for (address, name) in [
            ("10.0.0.2:7443", "10.0.0.2"),
            ("[2001:db8::2]:7443", "2001:db8::2"),
            ("host.example:1", "host.example"),
        ] {
            assert_eq!(parts(address), [address, address, name, ""]);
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
            "host.example:7443/team",
        ] {
            let error = RemoteAddress::parse(invalid).unwrap_err();
            assert!(matches!(error, RemoteError::InvalidAddress(_)), "{invalid}");
        }
    }

    #[test]
    fn a_url_can_have_a_path_and_no_port() {
        for (url, expected) in [
            ("https://a.b", ["a.b:443", "a.b", "a.b", ""]),
            ("https://a.b:443/", ["a.b:443", "a.b", "a.b", ""]),
            ("https://a.b:8443/c", ["a.b:8443", "a.b:8443", "a.b", "/c"]),
            (
                "https://[::1]/c/d-1/",
                ["[::1]:443", "[::1]", "::1", "/c/d-1"],
            ),
            ("https://[::1]:1", ["[::1]:1", "[::1]:1", "::1", ""]),
        ] {
            assert_eq!(parts(url), expected, "{url}");
        }
        for invalid in [
            "https://",
            "https:///a",
            "https://a.b:/",
            "https://a.b//",
            "https://a.b/c//d",
            "https://a.b/c/../d",
            "https://a.b/.",
            "https://a.b/%2e%2e",
            "https://a.b/c d",
            "https://a.b/c\r\nd: e",
            "http://127.0.0.1:80",
        ] {
            let error = RemoteAddress::parse(invalid).unwrap_err();
            assert!(matches!(error, RemoteError::InvalidAddress(_)), "{invalid}");
        }
    }

    #[test]
    fn an_error_does_not_contain_a_password() {
        for url in [
            "https://user:secret@a.b/",
            "user:secret@a.b:443",
            "https://a.b/?token=secret",
            "https://a.b/#secret",
        ] {
            let error = RemoteAddress::parse(url).unwrap_err();
            assert!(!format!("{error} {error:?}").contains("secret"), "{url}");
        }
    }

    proptest! {
        #[test]
        fn a_valid_address_cannot_add_a_header(rest in ".{0,40}") {
            if let Ok(address) = RemoteAddress::parse(&format!("https://{rest}")) {
                let head = format!("{}{}", address.host_header, address.base_path);
                prop_assert!(head.bytes().all(|byte| byte.is_ascii_graphic()));
            }
        }
    }
}
