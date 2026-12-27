//! Hexadecimal representation of binary data in documents.

use std::fmt::{self, Debug, Formatter};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// Opaque binary data, such as the registers of a device. The JSON representation is a string with
/// two hexadecimal digits per byte.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct HexBytes(Vec<u8>);

impl HexBytes {
    /// Returns the bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Returns whether there are no bytes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the hexadecimal digits.
    fn digits(&self) -> String {
        // A VM can be paused meanwhile, and `write!` for each byte takes much longer.
        let mut text = String::with_capacity(self.0.len().saturating_mul(2));
        for byte in &self.0 {
            text.push(digit(byte >> 4));
            text.push(digit(byte & 0xf));
        }
        text
    }
}

/// Returns the hexadecimal digit for a value below 16.
fn digit(value: u8) -> char {
    char::from_digit(value.into(), 16).unwrap_or('0')
}

impl From<&[u8]> for HexBytes {
    fn from(bytes: &[u8]) -> Self {
        Self(bytes.to_vec())
    }
}

impl Debug for HexBytes {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.digits())
    }
}

impl Serialize for HexBytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.digits())
    }
}

impl<'de> Deserialize<'de> for HexBytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let (pairs, rest) = text.as_bytes().as_chunks();
        let bytes = pairs.iter().map(|[high, low]| {
            let digit = |digit: u8| char::from(digit).to_digit(16);
            let value = digit(*high)?.checked_mul(16)?.checked_add(digit(*low)?)?;
            u8::try_from(value).ok()
        });
        bytes
            .collect::<Option<_>>()
            .filter(|_| rest.is_empty())
            .map(Self)
            .ok_or_else(|| de::Error::custom("bytes have two hexadecimal digits each"))
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn each_byte_has_two_digits() {
        let bytes = HexBytes::from(&[0, 9, 0x0a, 0x7f, 0xf0, 0xff][..]);
        assert_eq!(format!("{bytes:?}"), "00090a7ff0ff");
    }

    #[test]
    fn anything_but_pairs_of_digits_is_refused() {
        for text in ["\"0\"", "\"0g\"", "\"+1\"", "\"0 \"", "\"é\"", "7", "[1]"] {
            serde_json::from_str::<HexBytes>(text).unwrap_err();
        }
    }

    proptest! {
        #[test]
        fn bytes_are_a_text_and_back(bytes: Vec<u8>) {
            let original = HexBytes::from(&bytes[..]);
            let text = serde_json::to_string(&original).unwrap();
            prop_assert_eq!(text.len(), bytes.len() * 2 + 2);
            prop_assert_eq!(serde_json::from_str::<HexBytes>(&text).unwrap(), original);
        }
    }
}
