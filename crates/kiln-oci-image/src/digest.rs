//! SHA-256 digests, which identify the parts of an image.

use std::fmt::{self, Debug, Display, Formatter};
use std::io::{self, Read};
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest as _, Sha256};
use thiserror::Error;

/// The name of the algorithm in the text of a digest.
const ALGORITHM: &str = "sha256";

/// The SHA-256 digest of a part of an image, with the text form `sha256:0123…`.
#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Digest([u8; 32]);

/// The text is not a SHA-256 digest.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[error("`{}` is not a SHA-256 digest, such as `sha256:` and 64 hexadecimal digits", .0.escape_debug())]
pub struct InvalidDigest(String);

impl Digest {
    /// Computes the digest of `content`.
    #[must_use]
    pub fn of(content: &[u8]) -> Self {
        Self(Sha256::digest(content).into())
    }

    /// Returns the bytes of the digest.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Returns the digits, which are the name of the file in an OCI layout. The name consists of 64
    /// lower-case hexadecimal digits, so it is safe as a part of a path.
    #[must_use]
    pub fn digits(&self) -> String {
        use fmt::Write;
        let mut digits = String::with_capacity(64);
        for byte in self.0 {
            // A write to a string cannot fail.
            let _ = write!(digits, "{byte:02x}");
        }
        digits
    }

    /// Reads a digest from its digits.
    pub(crate) fn from_digits(digits: &[u8]) -> Option<Self> {
        let (pairs, []) = digits.as_chunks::<2>() else {
            return None;
        };
        let mut bytes = [0; 32];
        if pairs.len() != bytes.len() {
            return None;
        }
        for (byte, [high, low]) in bytes.iter_mut().zip(pairs) {
            *byte = digit(*high)? << 4 | digit(*low)?;
        }
        Some(Self(bytes))
    }
}

/// Returns the value of a lower-case hexadecimal digit.
fn digit(character: u8) -> Option<u8> {
    match character {
        b'0'..=b'9' => Some(character - b'0'),
        b'a'..=b'f' => Some(character - b'a' + 10),
        _ => None,
    }
}

impl Display for Digest {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "{ALGORITHM}:{}", self.digits())
    }
}

impl Debug for Digest {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(self, formatter)
    }
}

impl FromStr for Digest {
    type Err = InvalidDigest;

    fn from_str(text: &str) -> Result<Self, InvalidDigest> {
        text.strip_prefix(ALGORITHM)
            .and_then(|rest| rest.strip_prefix(':'))
            .and_then(|digits| Self::from_digits(digits.as_bytes()))
            .ok_or_else(|| InvalidDigest(text.chars().take(100).collect()))
    }
}

impl Serialize for Digest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Digest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// The digest of content that arrives in pieces.
#[derive(Clone, Debug, Default)]
pub struct IncrementalDigest(Sha256);

impl IncrementalDigest {
    /// Adds the next piece.
    pub fn update(&mut self, piece: &[u8]) {
        self.0.update(piece);
    }

    /// Returns the digest of all pieces.
    #[must_use]
    pub fn finish(self) -> Digest {
        Digest(self.0.finalize().into())
    }
}

/// A reader that computes the digest of everything that it returns.
pub(crate) struct DigestReader<R> {
    /// The source of the bytes.
    source: R,
    /// The state of the computation. Without it, the reader only returns the bytes.
    state: Option<Sha256>,
    /// Whether the source has ended.
    is_complete: bool,
}

impl<R> DigestReader<R> {
    /// Returns a reader that has read nothing. It computes no digest if `is_active` is false.
    pub(crate) fn new(source: R, is_active: bool) -> Self {
        Self {
            source,
            state: is_active.then(Sha256::new),
            is_complete: false,
        }
    }

    /// Returns the source and the digest. There is no digest if the reader was not at the end.
    pub(crate) fn finish(self) -> (R, Option<Digest>) {
        let state = self.state.filter(|_| self.is_complete);
        let digest = state.map(|state| Digest(state.finalize().into()));
        (self.source, digest)
    }
}

impl<R: Read> Read for DigestReader<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let count = self.source.read(bytes)?;
        if count == 0 && !bytes.is_empty() {
            self.is_complete = true;
        }
        if let Some(state) = &mut self.state {
            state.update(bytes.get(..count).unwrap_or_default());
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The digest of no bytes.
    const EMPTY: &str = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    #[test]
    fn a_digest_has_a_text_form() {
        assert_eq!(Digest::of(b"").to_string(), EMPTY);
        assert_eq!(EMPTY.parse(), Ok(Digest::of(b"")));
    }

    #[test]
    fn a_text_that_is_not_a_digest_is_refused() {
        for text in [
            "",
            "sha256:",
            "sha256:../../../../etc/passwd",
            &EMPTY.to_uppercase(),
            &EMPTY[..70],
            &format!("{EMPTY}00"),
            &EMPTY.replace("sha256", "sha512"),
        ] {
            assert!(text.parse::<Digest>().is_err(), "{text}");
        }
    }
}
