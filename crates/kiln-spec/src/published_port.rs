//! Published ports: ports of the host that are forwarded to a guest.

use std::fmt::{self, Display, Formatter};
use std::net::Ipv4Addr;
use std::num::NonZeroU16;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// A port of the host that is forwarded to a port of the guest, such as `8080:80`,
/// `0.0.0.0:8080:80` or `udp:5353:53`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PublishedPort {
    /// The protocol. The text form omits TCP.
    pub protocol: PortProtocol,
    /// The address of the host that accepts connections. The text form omits the loopback address.
    pub address: Ipv4Addr,
    /// The port of the host.
    pub host: NonZeroU16,
    /// The port of the guest.
    pub guest: NonZeroU16,
}

/// The transport protocol of a published port.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum PortProtocol {
    /// TCP.
    Tcp,
    /// UDP.
    Udp,
}

/// The error for a string that is not a published port.
#[derive(Debug, Eq, PartialEq)]
pub struct InvalidPublishedPort(String);

impl Display for InvalidPublishedPort {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:?} is not a published port: write `HOST:GUEST`, `ADDRESS:HOST:GUEST` or \
             `udp:HOST:GUEST`, such as `8080:80`",
            self.0
        )
    }
}

impl std::error::Error for InvalidPublishedPort {}

impl PublishedPort {
    /// Parses the text form.
    fn parse(text: &str) -> Option<Self> {
        let (protocol, rest) = match text.split_once(':')? {
            ("tcp", rest) => (PortProtocol::Tcp, rest),
            ("udp", rest) => (PortProtocol::Udp, rest),
            _ => (PortProtocol::Tcp, text),
        };
        let (rest, guest) = rest.rsplit_once(':')?;
        let (address, host) = match rest.rsplit_once(':') {
            Some((address, host)) => (address.parse().ok()?, host),
            None => (Ipv4Addr::LOCALHOST, rest),
        };
        Some(Self {
            protocol,
            address,
            host: port(host)?,
            guest: port(guest)?,
        })
    }
}

/// Parses a port number. Unlike the standard library, this function does not accept a sign.
fn port(text: &str) -> Option<NonZeroU16> {
    let is_plain = text.bytes().all(|byte| byte.is_ascii_digit());
    text.parse().ok().filter(|_| is_plain)
}

impl FromStr for PublishedPort {
    type Err = InvalidPublishedPort;

    fn from_str(text: &str) -> Result<Self, InvalidPublishedPort> {
        Self::parse(text).ok_or_else(|| InvalidPublishedPort(text.to_owned()))
    }
}

impl Display for PublishedPort {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        if self.protocol == PortProtocol::Udp {
            formatter.write_str("udp:")?;
        }
        if self.address != Ipv4Addr::LOCALHOST {
            write!(formatter, "{}:", self.address)?;
        }
        write!(formatter, "{}:{}", self.host, self.guest)
    }
}

impl Serialize for PublishedPort {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PublishedPort {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn defaults_are_tcp_and_loopback() {
        let port: PublishedPort = "8080:80".parse().unwrap();
        let expected = PublishedPort {
            protocol: PortProtocol::Tcp,
            address: Ipv4Addr::LOCALHOST,
            host: NonZeroU16::new(8080).unwrap(),
            guest: NonZeroU16::new(80).unwrap(),
        };
        assert_eq!(port, expected);
        assert_eq!("tcp:127.0.0.1:8080:80".parse(), Ok(expected));
    }

    #[test]
    fn invalid_ports_are_refused() {
        for text in [
            "",
            "80",
            ":",
            "8080:",
            ":80",
            "0:80",
            "80:0",
            "65536:80",
            "+80:80",
            "sctp:80:80",
            "localhost:80:80",
            "::1:80:80",
            "tcp:80",
            "1.2.3:80:80",
            "80:80:80",
            "80 :80",
        ] {
            assert!(text.parse::<PublishedPort>().is_err(), "{text}");
        }
    }

    proptest! {
        #[test]
        fn the_text_form_round_trips(
            is_udp: bool, address: u32, host: NonZeroU16, guest: NonZeroU16,
        ) {
            let port = PublishedPort {
                protocol: if is_udp { PortProtocol::Udp } else { PortProtocol::Tcp },
                address: Ipv4Addr::from_bits(address),
                host,
                guest,
            };
            prop_assert_eq!(port.to_string().parse(), Ok(port));
        }
    }
}
