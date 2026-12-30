//! HTTP proxies, which many company networks require.
//!
//! The variables of the environment are those of curl and of the programs in Go. A connection with
//! TLS passes the proxy through a *tunnel*: the client sends the request `CONNECT` with the name of
//! the server, and the proxy then forwards all bytes in both directions. The proxy therefore can
//! neither read nor change them.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::net::IpAddr;

use crate::authorization::Authorization;
use crate::url::{Origin, Scheme, Url, split_port};

/// The variables with the proxy, in the order of their use.
const PROXY_VARIABLES: [&str; 4] = ["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"];

/// The variables with the servers that are reached without the proxy.
const EXCEPTION_VARIABLES: [&str; 2] = ["no_proxy", "NO_PROXY"];

/// The maximum size of the response to `CONNECT`, in bytes.
const MAX_RESPONSE_SIZE: usize = 16 << 10;

/// A proxy.
#[derive(Clone, Debug)]
pub(crate) struct Proxy {
    /// The server.
    pub(crate) origin: Origin,
    /// The secret for the proxy.
    authorization: Option<Authorization>,
}

/// Which servers are reached through a proxy.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProxySetup {
    /// The proxy, or the reason why its URL cannot be used.
    proxy: Option<Result<Proxy, String>>,
    /// The servers that are reached directly.
    exceptions: Vec<Exception>,
}

/// Servers that are reached directly.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Exception {
    /// All servers.
    All,
    /// A domain and its subdomains.
    Domain {
        /// The name in lower case, without a leading period.
        name: String,
        /// The port, unless the exception is for all ports.
        port: Option<u16>,
    },
    /// A range of addresses.
    Network {
        /// The first address.
        address: IpAddr,
        /// The number of equal bits at the start of all addresses.
        prefix_length: u8,
        /// The port, unless the exception is for all ports.
        port: Option<u16>,
    },
}

impl ProxySetup {
    /// Reads the variables of the environment, whose values a function returns.
    pub(crate) fn new(variables: &dyn Fn(&str) -> Option<OsString>) -> Self {
        let first = |names: &[&str]| {
            let values = names.iter().filter_map(|name| variables(name));
            let mut values = values.filter(|value| !value.is_empty());
            values
                .next()
                .map(|value| value.to_string_lossy().into_owned())
        };
        let exceptions = first(&EXCEPTION_VARIABLES).unwrap_or_default();
        let exceptions = exceptions.split(',').map(str::trim);
        Self {
            proxy: first(&PROXY_VARIABLES).map(|url| Proxy::parse(&url)),
            exceptions: exceptions.filter_map(Exception::parse).collect(),
        }
    }

    /// Returns the proxy for a server, or `None` if it is reached directly. A server without TLS is
    /// always reached directly, because it is in the local network.
    ///
    /// # Errors
    ///
    /// Fails if the server needs the proxy, and its URL cannot be used.
    pub(crate) fn proxy_for(&self, server: &Origin) -> Result<Option<&Proxy>, String> {
        let is_direct = server.scheme == Scheme::Http
            || server.is_loopback()
            || self.exceptions.iter().any(|one| one.contains(server));
        match &self.proxy {
            Some(proxy) if !is_direct => proxy.as_ref().map(Some).map_err(Clone::clone),
            _ => Ok(None),
        }
    }
}

impl Proxy {
    /// Reads the URL of a proxy, whose scheme is optional.
    fn parse(text: &str) -> Result<Self, String> {
        let (scheme, rest) = text.split_once("://").unwrap_or(("http", text));
        if !scheme.eq_ignore_ascii_case("http") {
            return Err(format!(
                "Kiln supports only proxies with the scheme http, and not {scheme}"
            ));
        }
        let end = rest.find('/').unwrap_or(rest.len());
        let authority = rest.get(..end).unwrap_or_default();
        // A password can contain this character too.
        let (user, host) = match authority.rsplit_once('@') {
            Some((user, host)) => (Some(user), host),
            None => (None, authority),
        };
        // The message does not contain the URL, which can have a password.
        let url = Url::parse(&format!("http://{host}/"));
        let url = url.ok_or("the URL of the proxy in the environment is invalid")?;
        let authorization = user.map(|user| {
            let (name, password) = user.split_once(':').unwrap_or((user, ""));
            Authorization::of_user(&decoded(name), &decoded(password))
        });
        Ok(Self {
            origin: url.origin,
            authorization,
        })
    }

    /// Creates a tunnel to a server over a connection to the proxy.
    ///
    /// # Errors
    ///
    /// Fails if the proxy refuses the tunnel, or if the connection fails.
    pub(crate) fn open_tunnel(
        &self,
        connection: &mut (impl Read + Write),
        server: &Origin,
    ) -> io::Result<()> {
        let host = &server.host;
        let port = server.port;
        let host = if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        let mut request = format!("CONNECT {host} HTTP/1.1\r\nHost: {host}\r\n");
        if let Some(authorization) = &self.authorization {
            request.extend(["Proxy-Authorization: ", authorization.header(), "\r\n"]);
        }
        request.push_str("\r\n");
        connection.write_all(request.as_bytes())?;
        connection.flush()?;
        match read_status(connection)? {
            200..=299 => Ok(()),
            407 => Err(io::Error::other(
                "the proxy requires a user name and a password",
            )),
            status => Err(io::Error::other(format!(
                "the proxy refuses the connection with the status {status}"
            ))),
        }
    }
}

impl Exception {
    /// Reads an entry of the list. Returns `None` for an empty one.
    fn parse(entry: &str) -> Option<Self> {
        if entry == "*" {
            return Some(Self::All);
        }
        let network = |address, prefix_length, port| Self::Network {
            address,
            prefix_length,
            port,
        };
        if let Some((address, length)) = entry.split_once('/') {
            return Some(network(address.parse().ok()?, length.parse().ok()?, None));
        }
        // An IPv6 address without a port can lack its brackets.
        if let Ok(address) = entry.parse() {
            return Some(network(address, 128, None));
        }
        let name = entry.trim_start_matches("*.").trim_start_matches('.');
        let (name, port) = split_port(name)?;
        let port = match port {
            Some(port) => Some(port.parse().ok()?),
            None => None,
        };
        Some(match name.parse() {
            Ok(address) => network(address, 128, port),
            Err(_) => Self::Domain {
                name: name.to_ascii_lowercase(),
                port,
            },
        })
    }

    /// Returns whether a server is one of these.
    fn contains(&self, server: &Origin) -> bool {
        let has_port = |port: &Option<u16>| port.is_none_or(|port| port == server.port);
        match self {
            Self::All => true,
            Self::Domain { name, port } => {
                let subdomain = server.host.strip_suffix(name.as_str());
                let is_same = subdomain.is_some_and(|rest| rest.is_empty() || rest.ends_with('.'));
                is_same && has_port(port)
            }
            Self::Network {
                address,
                prefix_length,
                port,
            } => {
                let host = server.host.parse::<IpAddr>();
                host.is_ok_and(|host| has_prefix(host, *address, *prefix_length)) && has_port(port)
            }
        }
    }
}

/// Returns whether two addresses have the same bits at their start.
fn has_prefix(address: IpAddr, network: IpAddr, length: u8) -> bool {
    let (difference, size) = match (address, network) {
        (IpAddr::V4(address), IpAddr::V4(network)) => {
            let difference = address.to_bits() ^ network.to_bits();
            (u128::from(difference), 32)
        }
        (IpAddr::V6(address), IpAddr::V6(network)) => (address.to_bits() ^ network.to_bits(), 128),
        _ => return false,
    };
    let ignored = u32::from(length).min(size).abs_diff(size);
    difference.checked_shr(ignored).unwrap_or(0) == 0
}

/// Decodes the characters of a user name or a password that a URL contains as `%` and two digits.
fn decoded(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        let digits = (*first == b'%').then(|| tail.get(..2)).flatten();
        let digits = digits.and_then(|digits| std::str::from_utf8(digits).ok());
        let value = digits.and_then(|digits| u8::from_str_radix(digits, 16).ok());
        bytes.push(value.unwrap_or(*first));
        rest = match value {
            Some(_) => tail.get(2..).unwrap_or_default(),
            None => tail,
        };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Reads the head of a response, and returns its status. Reads no byte after the head, because it
/// would belong to the server behind the proxy.
pub(crate) fn read_status(connection: &mut impl Read) -> io::Result<u16> {
    let invalid = || io::Error::other("the proxy has sent an invalid response");
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        connection.read_exact(&mut byte)?;
        head.extend(byte);
        if head.len() > MAX_RESPONSE_SIZE {
            return Err(invalid());
        }
    }
    let head = String::from_utf8_lossy(&head);
    let status = head
        .strip_prefix("HTTP/1.")
        .and_then(|rest| rest.split(' ').nth(1));
    status
        .and_then(|status| status.trim_end().parse().ok())
        .ok_or_else(invalid)
}

#[cfg(test)]
mod tests;
