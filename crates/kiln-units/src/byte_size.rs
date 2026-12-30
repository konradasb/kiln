//! Sizes in bytes, and their text representation.

use std::fmt;
use std::str::FromStr;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

/// The supported units, largest first.
const UNITS: [(&str, u64); 5] = [
    ("TiB", 1 << 40),
    ("GiB", 1 << 30),
    ("MiB", 1 << 20),
    ("KiB", 1 << 10),
    ("B", 1),
];

/// A size in bytes. The text representation is an integer with a binary unit, such as `512MiB`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct ByteSize(u64);

impl ByteSize {
    /// Zero bytes.
    pub const ZERO: Self = Self(0);

    /// Creates a size from a number of bytes.
    #[must_use]
    pub const fn from_bytes(bytes: u64) -> Self {
        Self(bytes)
    }

    /// Creates a size from a number of KiB.
    #[must_use]
    pub const fn from_kib(kib: u32) -> Self {
        Self(widen(kib) << 10)
    }

    /// Creates a size from a number of MiB.
    #[must_use]
    pub const fn from_mib(mib: u32) -> Self {
        Self(widen(mib) << 20)
    }

    /// Creates a size from a number of GiB.
    #[must_use]
    pub const fn from_gib(gib: u32) -> Self {
        Self(widen(gib) << 30)
    }

    /// Creates a size from a `usize`, such as the length of a slice.
    #[must_use]
    #[expect(
        clippy::as_conversions,
        reason = "a usize has 64 bits, as checked below"
    )]
    pub const fn from_usize(bytes: usize) -> Self {
        Self(bytes as u64)
    }

    /// Returns the size in bytes.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Returns the size in bytes as a `usize`.
    #[must_use]
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "a usize has 64 bits, as checked below"
    )]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }

    /// Returns the sum of two sizes, or `None` on overflow.
    #[must_use]
    pub const fn checked_add(self, other: Self) -> Option<Self> {
        match self.0.checked_add(other.0) {
            Some(bytes) => Some(Self(bytes)),
            None => None,
        }
    }

    /// Returns the difference of two sizes, or `None` if `other` is larger.
    #[must_use]
    pub const fn checked_sub(self, other: Self) -> Option<Self> {
        match self.0.checked_sub(other.0) {
            Some(bytes) => Some(Self(bytes)),
            None => None,
        }
    }

    /// Returns whether the size is a multiple of `other`.
    #[must_use]
    pub const fn is_multiple_of(self, other: Self) -> bool {
        self.0.is_multiple_of(other.0)
    }
}

// KVM requires a 64-bit host, so conversions between `u64` and `usize` are lossless.
const _: () = assert!(usize::BITS == u64::BITS);

/// Converts to `u64` in a const context, where `u64::from` is not available.
#[expect(clippy::as_conversions, reason = "`u64::from` is not a const fn")]
const fn widen(number: u32) -> u64 {
    number as u64
}

impl fmt::Display for ByteSize {
    /// Formats the size in the largest unit that results in an integer.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (unit, bytes) = UNITS
            .into_iter()
            .find(|(_, bytes)| self.0 != 0 && self.0.is_multiple_of(*bytes))
            .unwrap_or(("B", 1));
        write!(formatter, "{}{unit}", self.0 / bytes)
    }
}

/// Error while parsing a size.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum ParseByteSizeError {
    /// The unit is missing.
    #[error("`{text}` has no unit; write `{text}MiB`, for example")]
    MissingUnit {
        /// The text.
        text: String,
    },
    /// The unit is unknown.
    #[error("`{unit}` is not a unit of size; use B, KiB, MiB, GiB or TiB")]
    UnknownUnit {
        /// The unknown unit.
        unit: String,
    },
    /// The unit is decimal or ambiguous, such as `MB` or `M`.
    #[error("`{unit}` could mean a power of ten; write `{suggestion}`")]
    AmbiguousUnit {
        /// The unit.
        unit: String,
        /// The binary unit that was probably intended.
        suggestion: &'static str,
    },
    /// The part before the unit is not an integer.
    #[error("`{text}` does not start with a whole number")]
    InvalidNumber {
        /// The text.
        text: String,
    },
    /// The size does not fit in 64 bits.
    #[error("`{text}` is too large")]
    TooLarge {
        /// The text.
        text: String,
    },
}

impl FromStr for ByteSize {
    type Err = ParseByteSizeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        let digits_end = text.find(|character: char| !character.is_ascii_digit());
        let (number, unit) = text.split_at(digits_end.unwrap_or(text.len()));
        let unit = unit.trim_start();
        if number.is_empty() || unit.starts_with(['.', ',']) {
            return Err(ParseByteSizeError::InvalidNumber {
                text: text.to_owned(),
            });
        }
        if unit.is_empty() {
            return Err(ParseByteSizeError::MissingUnit {
                text: text.to_owned(),
            });
        }
        let unit_bytes = unit_bytes(unit)?;
        number
            .parse::<u64>()
            .ok()
            .and_then(|number| number.checked_mul(unit_bytes))
            .map(Self)
            .ok_or_else(|| ParseByteSizeError::TooLarge {
                text: text.to_owned(),
            })
    }
}

/// Returns the number of bytes in a unit.
fn unit_bytes(unit: &str) -> Result<u64, ParseByteSizeError> {
    if let Some((_, bytes)) = UNITS.into_iter().find(|(name, _)| *name == unit) {
        return Ok(bytes);
    }
    let suggestion = match unit.to_ascii_lowercase().as_str() {
        "k" | "kb" | "kib" => "KiB",
        "m" | "mb" | "mib" => "MiB",
        "g" | "gb" | "gib" => "GiB",
        "t" | "tb" | "tib" => "TiB",
        _ => {
            return Err(ParseByteSizeError::UnknownUnit {
                unit: unit.to_owned(),
            });
        }
    };
    Err(ParseByteSizeError::AmbiguousUnit {
        unit: unit.to_owned(),
        suggestion,
    })
}

impl Serialize for ByteSize {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ByteSize {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ByteSizeVisitor)
    }
}

/// Deserializes a size. The visitor accepts numbers only to report the missing unit.
struct ByteSizeVisitor;

impl Visitor<'_> for ByteSizeVisitor {
    type Value = ByteSize;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a size such as \"512MiB\"")
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<ByteSize, E> {
        text.parse().map_err(E::custom)
    }

    fn visit_u64<E: de::Error>(self, number: u64) -> Result<ByteSize, E> {
        self.visit_str(&number.to_string())
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn parse(text: &str) -> Result<ByteSize, ParseByteSizeError> {
        text.parse()
    }

    #[test]
    fn sizes_are_shown_in_the_largest_whole_unit() {
        assert_eq!(ByteSize::from_mib(512).to_string(), "512MiB");
        assert_eq!(ByteSize::from_mib(1536).to_string(), "1536MiB");
        assert_eq!(ByteSize::from_mib(2048).to_string(), "2GiB");
        assert_eq!(ByteSize::from_bytes(1000).to_string(), "1000B");
        assert_eq!(ByteSize::ZERO.to_string(), "0B");
    }

    #[test]
    fn a_number_without_a_unit_is_refused() {
        let error = parse("512").unwrap_err();
        assert_eq!(
            error.to_string(),
            "`512` has no unit; write `512MiB`, for example"
        );
    }

    #[test]
    fn a_unit_that_could_be_a_power_of_ten_is_refused_with_a_hint() {
        for unit in ["M", "MB", "mb", "mib"] {
            let error = parse(&format!("512{unit}")).unwrap_err();
            assert!(error.to_string().ends_with("write `MiB`"), "{error}");
        }
    }

    #[test]
    fn other_mistakes_are_told_apart() {
        assert!(matches!(
            parse(""),
            Err(ParseByteSizeError::InvalidNumber { .. })
        ));
        assert!(matches!(
            parse("-1MiB"),
            Err(ParseByteSizeError::InvalidNumber { .. })
        ));
        assert!(matches!(
            parse("1.5GiB"),
            Err(ParseByteSizeError::InvalidNumber { .. })
        ));
        assert!(matches!(
            parse("5 apples"),
            Err(ParseByteSizeError::UnknownUnit { .. })
        ));
        assert!(matches!(
            parse("16777216TiB"),
            Err(ParseByteSizeError::TooLarge { .. })
        ));
    }

    #[test]
    fn json_holds_the_unit() {
        let size = ByteSize::from_gib(4);
        assert_eq!(serde_json::to_string(&size).unwrap(), r#""4GiB""#);
        assert_eq!(serde_json::from_str::<ByteSize>(r#""4GiB""#).unwrap(), size);
        let error = serde_json::from_str::<ByteSize>("4096").unwrap_err();
        assert!(error.to_string().contains("write `4096MiB`"), "{error}");
    }

    #[test]
    fn arithmetic_does_not_wrap() {
        let [one, last] = [1, u64::MAX].map(ByteSize::from_bytes);
        assert_eq!(last.checked_sub(one).unwrap().checked_add(one), Some(last));
        assert_eq!(last.checked_add(one), None);
        assert_eq!(one.checked_sub(last), None);
    }

    #[test]
    fn a_multiple_has_no_remainder() {
        let page = ByteSize::from_kib(4);
        for (bytes, is_multiple) in [(0, true), (4095, false), (4096, true), (4097, false)] {
            let size = ByteSize::from_bytes(bytes);
            assert_eq!(size.is_multiple_of(page), is_multiple, "{size}");
            assert_eq!(size.is_multiple_of(ByteSize::ZERO), bytes == 0, "{size}");
        }
    }

    proptest! {
        #[test]
        fn what_is_shown_can_be_read_back(bytes: u64) {
            let size = ByteSize::from_bytes(bytes);
            prop_assert_eq!(parse(&size.to_string()), Ok(size));
        }

        #[test]
        fn no_text_makes_parsing_panic(text: String) {
            let _ = parse(&text);
        }
    }
}
