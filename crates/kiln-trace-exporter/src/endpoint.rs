//! The destination of the spans.

use std::fmt::{self, Display, Formatter};
use std::path::PathBuf;

use thiserror::Error;

/// The path at which a collector receives traces.
const TRACES_PATH: &str = "/v1/traces";

/// The destination of the spans.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Endpoint {
    /// A collector that listens on a TCP port.
    Http {
        /// The host name or the IP address.
        host: String,
        /// The port.
        port: u16,
        /// The path of the request.
        path: String,
    },
    /// A collector that listens on a Unix socket.
    Socket(PathBuf),
    /// A file, to which each batch is appended as a line.
    File(PathBuf),
}

/// The part of the URL that the user has configured.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UrlKind {
    /// The URL for all signals. The path for traces is appended.
    Base,
    /// The URL for traces.
    Traces,
}

/// The reason why an endpoint cannot be used.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum EndpointError {
    /// The endpoint needs TLS.
    #[error("`https` is not supported; use a collector on this host, which can forward with TLS")]
    Encrypted,
    /// The URL has another scheme.
    #[error("the URL must start with `http://`, `unix://` or `file://`")]
    UnknownScheme,
    /// The URL contains a user name or a password.
    #[error("the URL must not contain a user name")]
    Credentials,
    /// The host or the port is invalid.
    #[error("invalid host or port")]
    InvalidHost,
    /// The path is relative, or is not valid in a request.
    #[error("invalid path")]
    InvalidPath,
}

impl Endpoint {
    /// Parses a URL.
    pub(crate) fn parse(url: &str, kind: UrlKind) -> Result<Self, EndpointError> {
        let (scheme, rest) = url.split_once("://").ok_or(EndpointError::UnknownScheme)?;
        match scheme.to_ascii_lowercase().as_str() {
            "http" => Self::http(rest, kind),
            "unix" => absolute(rest).map(Self::Socket),
            "file" => absolute(rest).map(Self::File),
            "https" => Err(EndpointError::Encrypted),
            _ => Err(EndpointError::UnknownScheme),
        }
    }

    /// Parses the part of an HTTP URL after the scheme.
    fn http(rest: &str, kind: UrlKind) -> Result<Self, EndpointError> {
        let (authority, path) = match rest.find('/') {
            Some(position) => rest.split_at(position),
            None => (rest, ""),
        };
        if authority.contains('@') {
            return Err(EndpointError::Credentials);
        }
        if !path.bytes().all(|byte| byte.is_ascii_graphic()) || path.contains('#') {
            return Err(EndpointError::InvalidPath);
        }
        let (host, port) = split_authority(authority).ok_or(EndpointError::InvalidHost)?;
        let path = match kind {
            UrlKind::Base => format!("{}{TRACES_PATH}", path.trim_end_matches('/')),
            UrlKind::Traces if path.is_empty() => "/".to_owned(),
            UrlKind::Traces => path.to_owned(),
        };
        Ok(Self::Http {
            host: host.to_owned(),
            port,
            path,
        })
    }

    /// Returns the path of the request.
    pub(crate) fn request_path(&self) -> &str {
        match self {
            Self::Http { path, .. } => path,
            Self::Socket(_) | Self::File(_) => TRACES_PATH,
        }
    }

    /// Returns the value of the header `Host`.
    pub(crate) fn host(&self) -> String {
        match self {
            Self::Http { host, port, .. } if host.contains(':') => format!("[{host}]:{port}"),
            Self::Http { host, port, .. } => format!("{host}:{port}"),
            Self::Socket(_) | Self::File(_) => "localhost".to_owned(),
        }
    }
}

/// Returns the host and the port, which is 80 by default. An IPv6 address is in brackets.
fn split_authority(authority: &str) -> Option<(&str, u16)> {
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        let is_address = host.parse::<std::net::Ipv6Addr>().is_ok();
        (
            is_address.then_some(host)?,
            rest.strip_prefix(':')
                .or_else(|| rest.is_empty().then_some("80"))?,
        )
    } else {
        let (host, port) = authority.split_once(':').unwrap_or((authority, "80"));
        let is_valid = |byte: u8| byte.is_ascii_alphanumeric() || b"-._".contains(&byte);
        (host.bytes().all(is_valid).then_some(host)?, port)
    };
    let port = port.parse().ok().filter(|port| *port != 0)?;
    (!host.is_empty()).then_some((host, port))
}

/// Returns an absolute path.
fn absolute(path: &str) -> Result<PathBuf, EndpointError> {
    if path.starts_with('/') && !path.contains('\0') {
        Ok(path.into())
    } else {
        Err(EndpointError::InvalidPath)
    }
}

/// Formats the endpoint for messages.
impl Display for Endpoint {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http { path, .. } => write!(formatter, "http://{}{path}", self.host()),
            Self::Socket(path) => write!(formatter, "unix://{}", path.display()),
            Self::File(path) => write!(formatter, "file://{}", path.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn the_base_url_is_extended_by_the_path_for_traces() {
        for (url, kind, expected) in [
            (
                "http://localhost:4318",
                UrlKind::Base,
                "http://localhost:4318/v1/traces",
            ),
            (
                "HTTP://localhost:4318/",
                UrlKind::Base,
                "http://localhost:4318/v1/traces",
            ),
            (
                "http://a.b/otlp/",
                UrlKind::Base,
                "http://a.b:80/otlp/v1/traces",
            ),
            (
                "http://[::1]:4318",
                UrlKind::Base,
                "http://[::1]:4318/v1/traces",
            ),
            (
                "http://localhost:4318",
                UrlKind::Traces,
                "http://localhost:4318/",
            ),
            (
                "http://localhost:4318/x?y=z",
                UrlKind::Traces,
                "http://localhost:4318/x?y=z",
            ),
            (
                "unix:///run/otel.sock",
                UrlKind::Base,
                "unix:///run/otel.sock",
            ),
            (
                "file:///run/spans.jsonl",
                UrlKind::Traces,
                "file:///run/spans.jsonl",
            ),
        ] {
            let endpoint = Endpoint::parse(url, kind).unwrap();
            assert_eq!(endpoint.to_string(), expected);
        }
    }

    #[test]
    fn an_invalid_url_has_a_reason() {
        for (url, expected) in [
            ("localhost:4318", EndpointError::UnknownScheme),
            ("grpc://localhost:4317", EndpointError::UnknownScheme),
            ("https://localhost:4318", EndpointError::Encrypted),
            ("http://user:word@localhost", EndpointError::Credentials),
            ("http://", EndpointError::InvalidHost),
            ("http://:4318", EndpointError::InvalidHost),
            ("http://a:0", EndpointError::InvalidHost),
            ("http://a:70000", EndpointError::InvalidHost),
            ("http://[::1", EndpointError::InvalidHost),
            ("http://[::1]4318", EndpointError::InvalidHost),
            ("http://[localhost]:1", EndpointError::InvalidHost),
            ("http://a\r\nb/", EndpointError::InvalidHost),
            ("http://a/b c", EndpointError::InvalidPath),
            ("http://a/b\r\nc: d", EndpointError::InvalidPath),
            ("unix://run/otel.sock", EndpointError::InvalidPath),
            ("file://", EndpointError::InvalidPath),
        ] {
            assert_eq!(
                Endpoint::parse(url, UrlKind::Base),
                Err(expected),
                "{url:?}"
            );
        }
    }

    proptest! {
        #[test]
        fn a_valid_url_cannot_add_a_header(rest in ".{0,40}") {
            if let Ok(endpoint) = Endpoint::parse(&format!("http://{rest}"), UrlKind::Base) {
                let head = format!("{}{}", endpoint.host(), endpoint.request_path());
                prop_assert!(head.bytes().all(|byte| byte.is_ascii_graphic()));
            }
        }
    }
}
