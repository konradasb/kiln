//! Destinations, and their text representation.

use std::fmt::{self, Display, Formatter};
use std::net::Ipv4Addr;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use thiserror::Error;

use crate::domain_name::{DomainName, NamePattern};
use crate::internet;
use crate::packet::Message;
use crate::service::{Service, number};

/// A destination that a guest may reach.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Destination {
    /// `everything`: the host, and all addresses that the host can reach.
    Everything,
    /// `internet`: all public addresses, and the name server.
    Internet,
    /// `dns`: the name server that Kiln provides.
    NameServer,
    /// An address range, such as `10.0.0.0/8` or `tcp:10.0.0.5:5432`.
    Addresses(AddressRange),
    /// The public addresses of a domain name, such as `github.com` or `tcp:*.github.com:443`.
    Names(NameRange),
}

/// An address range with an optional protocol and port range.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AddressRange {
    /// The first address.
    network: Ipv4Addr,
    /// The prefix length.
    prefix: u8,
    /// The permitted protocol and ports.
    service: Service,
}

/// A domain name, or all its subdomains, with an optional protocol and port range.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NameRange {
    /// The permitted names.
    pattern: NamePattern,
    /// The permitted protocol and ports.
    service: Service,
}

/// Error while parsing a destination.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum InvalidDestination {
    /// The syntax is invalid.
    #[error(
        "{0:?} is not a valid destination: write `everything`, `internet`, `dns`, a name such as \
         `github.com`, `*.github.com` or `tcp:github.com:443`, or addresses such as \
         `10.0.0.0/8`, `10.0.0.5:443` or `tcp:10.0.0.5:8000-8080`"
    )]
    Unknown(String),
    /// The address has bits outside the prefix.
    #[error("`{address}/{prefix}` is not a network address: write `{network}/{prefix}`")]
    WithinNetwork {
        /// The address.
        address: Ipv4Addr,
        /// The prefix length.
        prefix: u8,
        /// The network address for this prefix length.
        network: Ipv4Addr,
    },
}

impl AddressRange {
    /// Returns whether the range includes a message to this address.
    pub(crate) fn covers(&self, receiver: Ipv4Addr, message: Message) -> bool {
        internet::is_in(receiver, self.network, self.prefix) && self.service.covers(message)
    }

    /// Parses addresses such as `10.0.0.0/8`. Returns `None` if the syntax is invalid.
    fn parse(service: Service, addresses: &str) -> Option<Result<Self, InvalidDestination>> {
        let (address, prefix) = match addresses.split_once('/') {
            Some((address, prefix)) => (address, number(prefix)?),
            None => (addresses, 32),
        };
        let address: Ipv4Addr = address.parse().ok()?;
        let prefix = u8::try_from(prefix).ok().filter(|prefix| *prefix <= 32)?;
        let network = Ipv4Addr::from_bits(address.to_bits() & internet::mask(prefix));
        Some(if network == address {
            Ok(Self {
                network,
                prefix,
                service,
            })
        } else {
            Err(InvalidDestination::WithinNetwork {
                address,
                prefix,
                network,
            })
        })
    }
}

impl NameRange {
    /// Returns whether the range includes a name.
    pub(crate) fn has(&self, name: &DomainName) -> bool {
        self.pattern.matches(name)
    }

    /// Returns whether the range includes a message to an address of this name.
    pub(crate) fn covers(&self, name: &DomainName, message: Message) -> bool {
        self.service.covers(message) && self.has(name)
    }
}

impl FromStr for Destination {
    type Err = InvalidDestination;

    fn from_str(text: &str) -> Result<Self, InvalidDestination> {
        let unknown = || InvalidDestination::Unknown(text.to_owned());
        match text {
            "everything" => Ok(Self::Everything),
            "internet" => Ok(Self::Internet),
            "dns" => Ok(Self::NameServer),
            _ => {
                let (service, host) = Service::split(text).ok_or_else(unknown)?;
                if let Some(range) = AddressRange::parse(service, host) {
                    return range.map(Self::Addresses);
                }
                let pattern = NamePattern::parse(host).ok_or_else(unknown)?;
                Ok(Self::Names(NameRange { pattern, service }))
            }
        }
    }
}

impl Display for Destination {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Everything => formatter.write_str("everything"),
            Self::Internet => formatter.write_str("internet"),
            Self::NameServer => formatter.write_str("dns"),
            Self::Addresses(range) => range.fmt(formatter),
            Self::Names(range) => range.service.format(&range.pattern, formatter),
        }
    }
}

impl Display for AddressRange {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        if self.prefix == 32 {
            self.service.format(self.network, formatter)
        } else {
            let network = format_args!("{}/{}", self.network, self.prefix);
            self.service.format(network, formatter)
        }
    }
}

impl Serialize for Destination {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Destination {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(de::Error::custom)
    }
}
