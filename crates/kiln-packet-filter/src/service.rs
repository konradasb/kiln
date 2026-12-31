//! The protocol and the ports of a destination.

use std::fmt::{self, Display, Formatter};
use std::str::FromStr;

use crate::InvalidDestination;
use crate::packet::Message;

/// A protocol with ports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Protocol {
    /// TCP.
    Tcp,
    /// UDP.
    Udp,
}

/// A range of ports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PortRange {
    /// The first port.
    first: u16,
    /// The last port, which is not lower than the first.
    last: u16,
}

/// The optional parts of a destination, in front of and after its addresses or its name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Service {
    /// The permitted protocol, or `None` for all.
    protocol: Option<Protocol>,
    /// The permitted ports, or `None` for all.
    ports: Option<PortRange>,
}

impl Service {
    /// Splits a text such as `tcp:github.com:443` into the service and the host. Returns `None` if
    /// the ports are invalid.
    pub(crate) fn split(text: &str) -> Option<(Self, &str)> {
        let (protocol, rest) = match text.split_once(':') {
            Some(("tcp", rest)) => (Some(Protocol::Tcp), rest),
            Some(("udp", rest)) => (Some(Protocol::Udp), rest),
            _ => (None, text),
        };
        let (host, ports) = match rest.split_once(':') {
            Some((host, ports)) => (host, Some(ports.parse().ok()?)),
            None => (rest, None),
        };
        Some((Self { protocol, ports }, host))
    }

    /// Returns whether the service includes a message.
    pub(crate) fn covers(self, message: Message) -> bool {
        let (protocol, port) = match message {
            Message::Tcp { port, .. } => (Some(Protocol::Tcp), Some(port)),
            Message::Udp { port } => (Some(Protocol::Udp), Some(port)),
            Message::Fragment(protocol) => (Some(protocol), None),
            Message::EchoReply | Message::Other => (None, None),
        };
        let has_port =
            |ports: PortRange| port.is_some_and(|port| (ports.first..=ports.last).contains(&port));
        self.protocol.is_none_or(|only| protocol == Some(only)) && self.ports.is_none_or(has_port)
    }

    /// Formats the service around the text of a host.
    pub(crate) fn format(self, host: impl Display, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self.protocol {
            Some(Protocol::Tcp) => formatter.write_str("tcp:")?,
            Some(Protocol::Udp) => formatter.write_str("udp:")?,
            None => {}
        }
        host.fmt(formatter)?;
        match self.ports {
            Some(PortRange { first, last }) if first == last => write!(formatter, ":{first}"),
            Some(PortRange { first, last }) => write!(formatter, ":{first}-{last}"),
            None => Ok(()),
        }
    }
}

/// Parses a number that consists only of digits.
pub(crate) fn number(text: &str) -> Option<u16> {
    let is_plain = text.bytes().all(|byte| byte.is_ascii_digit());
    text.parse().ok().filter(|_| is_plain)
}

impl FromStr for PortRange {
    type Err = InvalidDestination;

    fn from_str(text: &str) -> Result<Self, InvalidDestination> {
        let (first, last) = text.split_once('-').unwrap_or((text, text));
        let ports = number(first).zip(number(last));
        let ports = ports.filter(|(first, last)| (1..=*last).contains(first));
        let (first, last) = ports.ok_or_else(|| InvalidDestination::Unknown(text.to_owned()))?;
        Ok(Self { first, last })
    }
}
