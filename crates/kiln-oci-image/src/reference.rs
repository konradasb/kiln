//! The names of images, with the rules of Docker.
//!
//! `alpine` is a short form of `docker.io/library/alpine:latest`. Users expect the short form, and
//! the complete form shows where an image comes from.

use std::fmt::{self, Display, Formatter};
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use crate::digest::Digest;

/// The registry of a name without one.
const DEFAULT_REGISTRY: &str = "docker.io";

/// The older name of the default registry.
const OLD_DEFAULT_REGISTRY: &str = "index.docker.io";

/// The first part of the repositories that Docker maintains, which users leave out.
const DEFAULT_NAMESPACE: &str = "library";

/// The tag of a name without one.
const DEFAULT_TAG: &str = "latest";

/// The maximum length of a registry and a repository together.
const MAX_NAME_LENGTH: usize = 255;

/// The maximum length of a tag.
const MAX_TAG_LENGTH: usize = 128;

/// The complete name of an image, such as `docker.io/library/alpine:latest`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ImageReference {
    /// The host of the registry, optionally with a port.
    registry: String,
    /// The path of the image in the registry.
    repository: String,
    /// The tag. It is missing if the name has only a digest.
    tag: Option<String>,
    /// The digest.
    digest: Option<Digest>,
}

/// The text is not the name of an image.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[error("`{}` is not the name of an image: {reason}", .name.escape_debug())]
pub struct InvalidReference {
    /// The text.
    name: String,
    /// The part that is invalid.
    reason: &'static str,
}

impl ImageReference {
    /// Returns the host of the registry, optionally with a port.
    #[must_use]
    pub fn registry(&self) -> &str {
        &self.registry
    }

    /// Returns the path of the image in the registry.
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }

    /// Returns the tag, unless the name has only a digest.
    #[must_use]
    pub fn tag(&self) -> Option<&str> {
        self.tag.as_deref()
    }

    /// Returns the digest, which fixes the content of the image.
    #[must_use]
    pub fn digest(&self) -> Option<&Digest> {
        self.digest.as_ref()
    }

    /// Returns the name without the parts that Docker adds, such as `alpine:latest`.
    #[must_use]
    pub fn familiar(&self) -> String {
        let name = self.to_string();
        let default = format!("{DEFAULT_REGISTRY}/");
        let official = format!("{default}{DEFAULT_NAMESPACE}/");
        let short = [official, default].into_iter().find_map(|prefix| {
            // Without its first parts, `docker.io/library/a/b` would be the name of another image.
            let short = name.strip_prefix(&prefix)?;
            (short.parse().as_ref() == Ok(self)).then(|| short.to_owned())
        });
        short.unwrap_or(name)
    }

    /// Reads a name. The error is the reason why it is invalid.
    fn parse(text: &str) -> Result<Self, &'static str> {
        let (name, digest) = match text.split_once('@') {
            Some((name, digest)) => {
                let digest = digest.parse().map_err(|_| "the digest is invalid")?;
                (name, Some(digest))
            }
            None => (text, None),
        };
        // The colon of a port comes before a slash.
        let (name, tag) = match name.rsplit_once(':') {
            Some((name, tag)) if !tag.contains('/') => (name, Some(tag)),
            _ => (name, None),
        };
        if tag.is_some_and(|tag| !is_tag(tag)) {
            return Err("the tag is invalid");
        }
        let (registry, repository) = match name.split_once('/') {
            Some((first, rest)) if is_registry(first) => (first, rest),
            _ => (DEFAULT_REGISTRY, name),
        };
        if !is_host(registry) {
            return Err("the registry is invalid");
        }
        let registry = match registry {
            OLD_DEFAULT_REGISTRY => DEFAULT_REGISTRY,
            _ => registry,
        };
        if repository.bytes().any(|byte| byte.is_ascii_uppercase()) {
            return Err("the repository must be in lower case");
        }
        if !repository.split('/').all(is_component) {
            return Err("the repository is invalid");
        }
        let is_official = registry == DEFAULT_REGISTRY && !repository.contains('/');
        // Such a name could be confused with a digest.
        if is_official && repository.len() == 64 && repository.bytes().all(is_digit) {
            return Err("the repository has the form of a digest");
        }
        let repository = if is_official {
            format!("{DEFAULT_NAMESPACE}/{repository}")
        } else {
            repository.to_owned()
        };
        if registry.len().saturating_add(repository.len()) >= MAX_NAME_LENGTH {
            return Err("the name is too long");
        }
        let tag = match (tag, digest) {
            (None, None) => Some(DEFAULT_TAG),
            (tag, _) => tag,
        };
        Ok(Self {
            registry: registry.to_owned(),
            repository,
            tag: tag.map(str::to_owned),
            digest,
        })
    }
}

/// Returns whether the first part of a name is a registry, and not a part of the repository.
fn is_registry(part: &str) -> bool {
    part == "localhost"
        || part.contains(['.', ':'])
        || part.bytes().any(|byte| byte.is_ascii_uppercase())
}

/// Returns whether a text is a host name or an address, optionally with a port.
fn is_host(text: &str) -> bool {
    let is_end = |rest: &str| {
        let port = rest.strip_prefix(':');
        rest.is_empty() || port.is_some_and(|port| port.parse::<u16>().is_ok())
    };
    if let Some(address) = text.strip_prefix('[') {
        return address.split_once(']').is_some_and(|(address, rest)| {
            address.parse::<std::net::Ipv6Addr>().is_ok() && is_end(rest)
        });
    }
    let (name, rest) = text.split_at(text.find(':').unwrap_or(text.len()));
    let is_label = |label: &str| {
        let is_valid = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
        !label.is_empty()
            && label.bytes().all(is_valid)
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    name.split('.').all(is_label) && is_end(rest)
}

/// Returns whether a text is a part of a repository: groups of letters and digits, separated by one
/// period, one or two underscores, or any number of hyphens.
fn is_component(text: &str) -> bool {
    let is_character = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let mut separator = String::new();
    for character in text.chars() {
        match character {
            '.' | '_' | '-' => separator.push(character),
            _ if !u8::try_from(character).is_ok_and(is_character) => return false,
            _ => {
                let is_valid = matches!(separator.as_str(), "" | "." | "_" | "__")
                    || separator.bytes().all(|byte| byte == b'-');
                if !is_valid {
                    return false;
                }
                separator.clear();
            }
        }
    }
    let is_start = |byte: &u8| is_character(*byte);
    separator.is_empty() && text.as_bytes().first().is_some_and(is_start)
}

/// Returns whether a text is a tag.
fn is_tag(text: &str) -> bool {
    let is_character = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    text.len() <= MAX_TAG_LENGTH
        && text.bytes().next().is_some_and(is_character)
        && text
            .bytes()
            .all(|byte| is_character(byte) || matches!(byte, b'.' | b'-'))
}

/// Returns whether a character is a lower-case hexadecimal digit.
fn is_digit(byte: u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'a'..=b'f')
}

impl FromStr for ImageReference {
    type Err = InvalidReference;

    fn from_str(text: &str) -> Result<Self, InvalidReference> {
        Self::parse(text).map_err(|reason| InvalidReference {
            name: text.chars().take(MAX_NAME_LENGTH).collect(),
            reason,
        })
    }
}

impl Display for ImageReference {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}", self.registry, self.repository)?;
        if let Some(tag) = &self.tag {
            write!(formatter, ":{tag}")?;
        }
        if let Some(digest) = &self.digest {
            write!(formatter, "@{digest}")?;
        }
        Ok(())
    }
}

impl Serialize for ImageReference {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ImageReference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A digest.
    const DIGEST: &str = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    #[test]
    fn a_short_name_is_completed_as_in_docker() {
        let port = "localhost:5000/a/b";
        for (short, complete) in [
            ("alpine", "docker.io/library/alpine:latest"),
            ("alpine:3", "docker.io/library/alpine:3"),
            ("index.docker.io/alpine", "docker.io/library/alpine:latest"),
            ("docker.io/user/app", "docker.io/user/app:latest"),
            (
                "user/a.b_c__d---e:V1_2.3-4",
                "docker.io/user/a.b_c__d---e:V1_2.3-4",
            ),
            ("localhost/app", "localhost/app:latest"),
            (port, "localhost:5000/a/b:latest"),
            ("[::1]:5000/app:1", "[::1]:5000/app:1"),
            ("ghcr.io/a/b/c:1", "ghcr.io/a/b/c:1"),
        ] {
            let reference: ImageReference = short.parse().unwrap();
            assert_eq!(reference.to_string(), complete);
            assert_eq!(complete.parse(), Ok(reference));
        }
        let with_digest: ImageReference = format!("alpine@{DIGEST}").parse().unwrap();
        assert_eq!(with_digest.tag(), None);
        assert_eq!(with_digest.digest().unwrap().to_string(), DIGEST);
        assert_eq!(with_digest.familiar(), format!("alpine@{DIGEST}"));
    }

    #[test]
    fn the_familiar_name_is_short() {
        for name in ["alpine:3", "user/app:1", "quay.io/library/app:1"] {
            let reference: ImageReference = name.parse().unwrap();
            assert_eq!(reference.familiar(), name);
        }
        for (name, familiar) in [
            ("docker.io/library/a/b:1", "library/a/b:1"),
            ("docker.io/a.b/c:1", "docker.io/a.b/c:1"),
            ("docker.io.example.com/app:1", "docker.io.example.com/app:1"),
            (
                "docker.io:5000/library/app:1",
                "docker.io:5000/library/app:1",
            ),
        ] {
            let reference: ImageReference = name.parse().unwrap();
            assert_eq!(reference.familiar(), familiar);
            assert_eq!(familiar.parse(), Ok(reference));
        }
    }

    #[test]
    fn an_invalid_name_is_refused() {
        let long = "a/".repeat(130) + "a";
        for name in [
            "",
            "/",
            ":1",
            "a:",
            "a:-1",
            "a:b:c",
            "A/b/../c",
            "Alpine",
            "a//b",
            "a/../b",
            "../a",
            "./a",
            "a___b",
            "a.-b",
            "-a",
            "a-",
            "a b",
            "ä",
            "a@sha256:12",
            "a.b:x/c",
            "a.b:99999/c",
            "-a.b/c",
            "[::x]/c",
            &DIGEST[7..],
            &long,
        ] {
            name.parse::<ImageReference>().expect_err(name);
        }
        // The complete name has 255 characters.
        let longest = "a".repeat(255 - "docker.io/library/".len());
        longest.parse::<ImageReference>().unwrap();
        format!("{longest}a").parse::<ImageReference>().unwrap_err();
    }
}
