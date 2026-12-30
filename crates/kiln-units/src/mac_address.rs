//! MAC addresses.

use std::fmt::{self, Display, Formatter};
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use thiserror::Error;

/// The bit in the first byte that marks a multicast address.
const GROUP: u8 = 1;

/// The unicast MAC address of a network interface, such as `02:00:00:00:00:01`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MacAddress([u8; 6]);

/// Error for an invalid MAC address.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[error("{text:?} is not the MAC address of a network card, such as 02:00:00:00:00:01")]
pub struct InvalidMacAddress {
    /// The rejected text.
    text: String,
}

impl MacAddress {
    /// Creates an address from its bytes.
    ///
    /// # Errors
    ///
    /// Fails if the address is a multicast address or all zeros.
    pub fn new(octets: [u8; 6]) -> Result<Self, InvalidMacAddress> {
        let address = Self(octets);
        if octets[0] & GROUP != 0 || octets == [0; 6] {
            return Err(InvalidMacAddress {
                text: address.to_string(),
            });
        }
        Ok(address)
    }

    /// Creates a locally administered address from these bytes, except the first.
    #[must_use]
    pub const fn locally_administered(mut octets: [u8; 6]) -> Self {
        octets[0] = 0x02;
        Self(octets)
    }

    /// Returns the bytes of the address.
    #[must_use]
    pub fn octets(self) -> [u8; 6] {
        self.0
    }
}

impl Display for MacAddress {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let [first, others @ ..] = self.0;
        write!(formatter, "{first:02x}")?;
        others
            .iter()
            .try_for_each(|octet| write!(formatter, ":{octet:02x}"))
    }
}

impl FromStr for MacAddress {
    type Err = InvalidMacAddress;

    fn from_str(text: &str) -> Result<Self, InvalidMacAddress> {
        let invalid = || InvalidMacAddress {
            text: text.to_owned(),
        };
        let mut parts = text.split(':');
        let mut octets = [0; 6];
        for octet in &mut octets {
            let part = parts.next().ok_or_else(invalid)?;
            // `from_str_radix` would also accept a sign.
            if part.len() != 2 || !part.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(invalid());
            }
            *octet = u8::from_str_radix(part, 16).map_err(|_| invalid())?;
        }
        if parts.next().is_some() {
            return Err(invalid());
        }
        Self::new(octets).map_err(|_| invalid())
    }
}

impl Serialize for MacAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for MacAddress {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn what_no_card_can_have_is_refused() {
        for text in [
            "",
            "02:00:00:00:00",
            "02:00:00:00:00:01:02",
            "02:00:00:00:00:1",
            "02:00:00:00:00:+1",
            "02-00-00-00-00-01",
            "00:00:00:00:00:00",
            "ff:ff:ff:ff:ff:ff",
            "01:00:5e:00:00:01",
        ] {
            assert!(text.parse::<MacAddress>().is_err(), "{text}");
        }
    }

    #[test]
    fn a_locally_administered_address_is_unicast_for_any_bytes() {
        let address = MacAddress::locally_administered([0xff, 1, 2, 3, 4, 5]);
        assert_eq!(address.octets(), [2, 1, 2, 3, 4, 5]);
        assert_eq!(MacAddress::new(address.octets()), Ok(address));
    }

    proptest! {
        #[test]
        fn an_address_is_read_as_it_is_written(octets: [u8; 6]) {
            prop_assume!(octets[0] & GROUP == 0 && octets != [0; 6]);
            let address = MacAddress::new(octets)?;
            prop_assert_eq!(address.to_string().parse(), Ok(address));
            prop_assert_eq!(address.to_string().to_uppercase().parse(), Ok(address));
        }
    }
}
