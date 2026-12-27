//! Addresses of PCI devices.

use std::fmt::{self, Display, Formatter};
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use thiserror::Error;

/// The address of a PCI device of the host, such as `0000:01:00.0`: domain, bus, device and
/// function. The domain can be omitted in a text, and is 0 then.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PciAddress {
    /// The domain.
    domain: u32,
    /// The bus.
    bus: u8,
    /// The device, below 32.
    device: u8,
    /// The function, below 8.
    function: u8,
}

/// Error for an invalid PCI address.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[error("{text:?} is not the address of a PCI device, such as 0000:01:00.0")]
pub struct InvalidPciAddress {
    /// The rejected text.
    text: String,
}

impl Display for PciAddress {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let Self {
            domain,
            bus,
            device,
            function,
        } = self;
        write!(formatter, "{domain:04x}:{bus:02x}:{device:02x}.{function}")
    }
}

impl FromStr for PciAddress {
    type Err = InvalidPciAddress;

    fn from_str(text: &str) -> Result<Self, InvalidPciAddress> {
        parse(text).ok_or_else(|| InvalidPciAddress {
            text: text.to_owned(),
        })
    }
}

/// Parses an address with or without a domain.
fn parse(text: &str) -> Option<PciAddress> {
    let (rest, function) = text.split_once('.')?;
    let (rest, device) = rest.rsplit_once(':')?;
    let (domain, bus) = match rest.split_once(':') {
        // Virtual PCI bridges of a host, such as that of Intel VMD, have domains beyond 16 bits.
        Some((domain, bus)) if (4..=8).contains(&domain.len()) => (number(domain)?, bus),
        Some(_) => return None,
        None => (0, rest),
    };
    if (bus.len(), device.len(), function.len()) != (2, 2, 1) {
        return None;
    }
    let small = |text| u8::try_from(number(text)?).ok();
    Some(PciAddress {
        domain,
        bus: small(bus)?,
        device: small(device).filter(|device| *device < 32)?,
        function: small(function).filter(|function| *function < 8)?,
    })
}

/// Parses a hexadecimal number without a sign.
fn number(text: &str) -> Option<u32> {
    // `from_str_radix` would also accept a sign.
    let is_number = text.bytes().all(|byte| byte.is_ascii_hexdigit());
    u32::from_str_radix(text, 16).ok().filter(|_| is_number)
}

impl Serialize for PciAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PciAddress {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_has_one_canonical_text() {
        for (text, canonical) in [
            ("0000:01:00.0", "0000:01:00.0"),
            ("01:00.0", "0000:01:00.0"),
            ("0000:C1:1F.7", "0000:c1:1f.7"),
            ("10000:e1:00.0", "10000:e1:00.0"),
        ] {
            let address: PciAddress = text.parse().unwrap();
            assert_eq!(address.to_string(), canonical);
        }
    }

    #[test]
    fn invalid_addresses_are_refused() {
        for text in [
            "",
            "01:00",
            "1:00.0",
            "01:20.0",
            "01:00.8",
            "+1:00.0",
            "000:01:00.0",
            "0000:01:00.00",
            "0:0000:01:00.0",
            "0000:01:00.0/../../x",
            "eth0",
        ] {
            assert!(text.parse::<PciAddress>().is_err(), "{text}");
        }
    }
}
