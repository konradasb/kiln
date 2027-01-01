//! CRC-32 checksums, which detect accidental damage but not tampering.

use std::fmt::{self, Display, Formatter};
use std::str::FromStr;

use crc32fast::Hasher;
use serde::{Deserialize, Serialize};

/// A CRC-32 checksum, compatible with the programs `crc32` and `gzip`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Checksum(u32);

impl Checksum {
    /// The number of hexadecimal digits in the text form.
    pub(crate) const DIGITS: usize = 8;

    /// Computes the checksum of a slice.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self(crc32fast::hash(bytes))
    }
}

/// The computation that a reader or writer of records performs on all of its bytes.
pub trait Digest: Default {
    /// Adds the next bytes.
    fn update(&mut self, bytes: &[u8]);
}

/// No computation, for a connection that protects its content itself.
impl Digest for () {
    fn update(&mut self, _bytes: &[u8]) {}
}

/// An incremental checksum computation.
///
/// It uses the carry-less multiplication of the CPU on x86-64, and the CRC-32 instructions on
/// aarch64. The speed is relevant, because the guest is paused while its memory is written to a
/// stream.
#[derive(Clone, Debug, Default)]
pub struct RunningChecksum(Hasher);

impl Digest for RunningChecksum {
    fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }
}

impl RunningChecksum {
    /// Returns the checksum of all bytes so far.
    pub(crate) fn finish(&self) -> Checksum {
        Checksum(self.0.clone().finalize())
    }
}

impl Display for Checksum {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:0digits$x}", self.0, digits = Self::DIGITS)
    }
}

impl From<Checksum> for String {
    fn from(checksum: Checksum) -> Self {
        checksum.to_string()
    }
}

impl FromStr for Checksum {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = "a checksum is eight hexadecimal digits";
        // `from_str_radix` accepts a sign.
        if text.len() != Self::DIGITS || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(error);
        }
        u32::from_str_radix(text, 16).map(Self).map_err(|_| error)
    }
}

impl TryFrom<String> for Checksum {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_matches_the_standard() {
        assert_eq!(Checksum::of(b"").to_string(), "00000000");
        // The check value of CRC-32/ISO-HDLC.
        assert_eq!(Checksum::of(b"123456789").to_string(), "cbf43926");
    }

    #[test]
    fn an_incremental_checksum_matches_a_single_one() {
        let bytes: Vec<u8> = (0..=u8::MAX).cycle().take(1000).collect();
        // Computed with Python's `zlib.crc32`.
        assert_eq!(Checksum::of(&bytes).to_string(), "74e3fb41");
        for split in 0..20 {
            let mut sum = RunningChecksum::default();
            let (first, second) = bytes.split_at(split);
            sum.update(first);
            sum.update(second);
            assert_eq!(sum.finish(), Checksum::of(&bytes));
        }
    }

    #[test]
    fn only_eight_digits_are_valid() {
        assert_eq!("cbf43926".parse(), Ok(Checksum(0xcbf4_3926)));
        for text in ["", "cbf4392", "cbf439260", "+bf43926", "cbf4392g"] {
            assert!(text.parse::<Checksum>().is_err(), "{text}");
        }
    }
}
