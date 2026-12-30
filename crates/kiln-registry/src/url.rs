//! The URLs of registries.
//!
//! A URL can come from a server, which redirects a request with it. The parser therefore accepts
//! only what a request can contain without a change: no user name, no spaces and no control
//! characters.

use std::fmt::{self, Display, Formatter};
use std::net::IpAddr;

/// The maximum length of a URL, in bytes. A signed URL of a storage service has up to 2 KiB.
const MAX_LENGTH: usize = 16 << 10;

/// The protocol of a URL.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Scheme {
    /// Without encryption.
    Http,
    /// With TLS.
    Https,
}

impl Scheme {
    /// Returns the text before the host.
    fn prefix(self) -> &'static str {
        match self {
            Self::Http => "http://",
            Self::Https => "https://",
        }
    }

    /// Returns the default port.
    fn port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }
}

/// A server: only requests to the same one may carry its credentials.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Origin {
    /// The protocol.
    pub(crate) scheme: Scheme,
    /// The host in lower case. An IPv6 address has no brackets.
    pub(crate) host: String,
    /// The port.
    pub(crate) port: u16,
}

impl Origin {
    /// Returns whether the server is this host.
    pub(crate) fn is_loopback(&self) -> bool {
        let address = self.host.parse::<IpAddr>();
        self.host == "localhost" || address.is_ok_and(|address| address.is_loopback())
    }
}

/// The host, with the port unless it is the default one, as in the header `Host`.
impl Display for Origin {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') {
            write!(formatter, "[{}]", self.host)?;
        } else {
            formatter.write_str(&self.host)?;
        }
        if self.port != self.scheme.port() {
            write!(formatter, ":{}", self.port)?;
        }
        Ok(())
    }
}

/// An absolute URL without a fragment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Url {
    /// The server.
    pub(crate) origin: Origin,
    /// The path and the query. It starts with a slash.
    pub(crate) target: String,
}

impl Url {
    /// Reads an absolute URL. Returns nothing if it is invalid.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let is_printable = text.bytes().all(|byte| byte.is_ascii_graphic());
        if text.len() > MAX_LENGTH || !is_printable {
            return None;
        }
        let schemes = [Scheme::Http, Scheme::Https];
        let (scheme, rest) = schemes.into_iter().find_map(|scheme| {
            let (start, rest) = text.split_at_checked(scheme.prefix().len())?;
            let is_equal = start.eq_ignore_ascii_case(scheme.prefix());
            is_equal.then_some((scheme, rest))
        })?;
        let (authority, target) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
        let (host, port) = split_port(authority)?;
        let port = match port {
            Some(port) => port.parse().ok().filter(|port| *port != 0)?,
            None => scheme.port(),
        };
        let target = target.split('#').next().unwrap_or_default();
        let slash = if target.starts_with('/') { "" } else { "/" };
        Some(Self {
            origin: Origin {
                scheme,
                host: host.to_ascii_lowercase(),
                port,
            },
            target: format!("{slash}{target}"),
        })
    }

    /// Returns another URL on the same server.
    pub(crate) fn with_target(&self, target: String) -> Self {
        Self {
            origin: self.origin.clone(),
            target,
        }
    }

    /// Resolves the location of a redirection, which can be relative to this URL.
    pub(crate) fn join(&self, location: &str) -> Option<Self> {
        if location.starts_with("//") {
            let scheme = self.origin.scheme.prefix().trim_end_matches("//");
            return Self::parse(&format!("{scheme}{location}"));
        }
        let start = location.split(['/', '?', '#']).next().unwrap_or_default();
        if start.contains(':') {
            return Self::parse(location);
        }
        let path = self.target.split('?').next().unwrap_or_default();
        let base = if location.starts_with('/') {
            ""
        } else if location.starts_with('?') {
            path
        } else {
            path.rfind('/').and_then(|end| path.get(..=end))?
        };
        let origin = &self.origin;
        let scheme = origin.scheme.prefix();
        Self::parse(&format!("{scheme}{origin}{base}{location}"))
    }

    /// Adds parameters to the query.
    pub(crate) fn with_parameters(mut self, parameters: &[(&str, &str)]) -> Self {
        let separator = if self.target.contains('?') { '&' } else { '?' };
        self.target.push(separator);
        self.target.push_str(&encode_parameters(parameters));
        self
    }
}

/// Splits the port from a host. Returns the host without brackets, or nothing if it is invalid.
pub(crate) fn split_port(authority: &str) -> Option<(&str, Option<&str>)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (address, rest) = rest.split_once(']')?;
        address.parse::<std::net::Ipv6Addr>().ok()?;
        let port = match rest {
            "" => None,
            _ => Some(rest.strip_prefix(':')?),
        };
        return Some((address, port));
    }
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let is_valid = |byte: u8| byte.is_ascii_alphanumeric() || b"-._".contains(&byte);
    (!host.is_empty() && host.bytes().all(is_valid)).then_some((host, port))
}

/// Encodes parameters for a query or for the body of a request.
pub(crate) fn encode_parameters(parameters: &[(&str, &str)]) -> String {
    let encoded = parameters
        .iter()
        .map(|(name, value)| format!("{name}={}", encode(value)));
    encoded.collect::<Vec<_>>().join("&")
}

/// Encodes a value, so that it contains no character with a meaning in a URL.
fn encode(value: &str) -> String {
    use fmt::Write;
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(byte.into());
        } else {
            // A write to a string cannot fail.
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads a valid URL, and returns the text form of its parts.
    fn parts(text: &str) -> (Scheme, String, String) {
        let url = Url::parse(text).unwrap();
        (url.origin.scheme, url.origin.to_string(), url.target)
    }

    #[test]
    fn a_url_has_a_server_and_a_target() {
        let https = |host: &str, target: &str| (Scheme::Https, host.into(), target.into());
        assert_eq!(parts("https://a.b"), https("a.b", "/"));
        assert_eq!(parts("HTTPS://A.b:443?q=1"), https("a.b", "/?q=1"));
        assert_eq!(parts("https://a:5000/v2/#part"), https("a:5000", "/v2/"));
        assert_eq!(
            parts("http://[::1]:5000/v2/"),
            (Scheme::Http, "[::1]:5000".into(), "/v2/".into())
        );
    }

    #[test]
    fn an_unusual_url_is_refused() {
        let urls = [
            "",
            "ftp://a/",
            "https://",
            "https:///path",
            "https://user@a/",
            "https://a b/",
            "https://a/b c",
            "https://a/\r\nHost: b",
            "https://a:0/",
            "https://a:65536/",
            "https://a:/",
            "https://[::1/",
            "https://[::1]5/",
            "https://[a]/",
            "https://ä/",
        ];
        for url in urls {
            assert_eq!(Url::parse(url), None, "{url}");
        }
        assert_eq!(
            Url::parse(&format!("https://a/{}", "b".repeat(MAX_LENGTH))),
            None
        );
    }

    #[test]
    fn a_location_can_be_relative() {
        let base = Url::parse("https://a:5000/v2/app/blobs/x?y=/z").unwrap();
        let join = |location: &str| {
            let url = base.join(location)?;
            let prefix = url.origin.scheme.prefix();
            Some(format!("{prefix}{}{}", url.origin, url.target))
        };
        let expected = [
            ("http://b/c", "http://b/c"),
            ("//b/c", "https://b/c"),
            ("/c?d", "https://a:5000/c?d"),
            ("c", "https://a:5000/v2/app/blobs/c"),
            ("c?d=http://e", "https://a:5000/v2/app/blobs/c?d=http://e"),
            ("?c", "https://a:5000/v2/app/blobs/x?c"),
        ];
        for (location, url) in expected {
            assert_eq!(join(location).as_deref(), Some(url), "{location}");
        }
        assert_eq!(join("javascript:alert(1)"), None);
    }

    #[test]
    fn parameters_are_encoded() {
        let url = Url::parse("https://a/token?x=1").unwrap();
        let url = url.with_parameters(&[("scope", "repository:a/b:pull"), ("service", "a b&c")]);
        assert_eq!(
            url.target,
            "/token?x=1&scope=repository%3Aa%2Fb%3Apull&service=a%20b%26c"
        );
    }

    #[test]
    fn only_addresses_of_this_host_are_loopback() {
        let is_loopback = |host: &str| {
            let url = Url::parse(&format!("http://{host}/")).unwrap();
            url.origin.is_loopback()
        };
        for host in [
            "localhost",
            "LOCALHOST:5000",
            "127.0.0.1",
            "127.8.0.1:80",
            "[::1]:5000",
        ] {
            assert!(is_loopback(host), "{host}");
        }
        for host in [
            "localhost.example",
            "127.0.0.1.example",
            "10.0.0.1",
            "[::2]",
        ] {
            assert!(!is_loopback(host), "{host}");
        }
    }
}
