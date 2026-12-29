//! The address of a host for `ssh`.

use std::fmt::{self, Display, Formatter};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The maximum length in bytes. A DNS name has at most 253.
const MAX_LENGTH: usize = 512;

/// The permitted characters besides ASCII letters and digits. None of them has a special meaning in
/// a shell, which can receive parts of a destination from a `ProxyCommand` of the user. `%`
/// precedes the zone of an IPv6 address.
const PUNCTUATION: &[u8] = b".-_+@:/[]%";

/// The scheme of a destination in the form of a URL.
const SCHEME: &str = "ssh://";

/// A destination of `ssh`: `[USER@]HOST`, a name in the configuration of the user, or
/// `ssh://[USER@]HOST[:PORT]`.
///
/// `ssh` cannot mistake it for an option, because neither the user nor the host begins with `-`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Destination(String);

/// The error for a text that is not a destination.
#[derive(Debug, Error)]
#[error(
    "`{0}` is not a destination of `ssh`: expected `USER@HOST`, a host in the configuration of \
     `ssh`, or `ssh://USER@HOST:PORT`"
)]
pub struct InvalidDestination(String);

impl Destination {
    /// Returns the text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Destination {
    type Err = InvalidDestination;

    fn from_str(text: &str) -> Result<Self, InvalidDestination> {
        let is_allowed = |byte: u8| byte.is_ascii_alphanumeric() || PUNCTUATION.contains(&byte);
        let address = text.strip_prefix(SCHEME);
        let has_scheme = address.is_some();
        let address = address.unwrap_or(text);
        // A user name can contain `@`, and `ssh` splits at the last one.
        let (user, host) = match address.rsplit_once('@') {
            Some((user, host)) => (Some(user), host),
            None => (None, address),
        };
        // An address in brackets is one of IPv6.
        let is_first = |byte: &u8| byte.is_ascii_alphanumeric() || b"_[".contains(byte);
        let is_part = |part: &str| part.as_bytes().first().is_some_and(is_first);
        let is_valid = text.len() <= MAX_LENGTH
            && text.bytes().all(is_allowed)
            && is_part(host)
            && user.is_none_or(is_part)
            // The same applies if a program splits at the first `@`.
            && !address.contains("@-")
            // Outside a URL, a slash would hide a missing scheme.
            && !address.trim_end_matches('/').contains('/')
            && (has_scheme || !address.ends_with('/'));
        if is_valid {
            Ok(Self(text.to_owned()))
        } else {
            Err(InvalidDestination(text.to_owned()))
        }
    }
}

impl TryFrom<String> for Destination {
    type Error = InvalidDestination;

    fn try_from(text: String) -> Result<Self, InvalidDestination> {
        text.parse()
    }
}

impl From<Destination> for String {
    fn from(destination: Destination) -> Self {
        destination.0
    }
}

impl Display for Destination {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn users_ports_and_addresses_are_accepted() {
        for text in [
            "fra1",
            "root@10.0.0.2",
            "root@fra1.example",
            "first.last@example.com@fra1.example",
            "ssh://root@fra1.example:2222",
            "ssh://root@[2001:db8::1]:22/",
            "root@fe80::1%eth0",
        ] {
            assert_eq!(text.parse::<Destination>().unwrap().as_str(), text);
        }
    }

    #[test]
    fn options_and_shell_code_are_refused() {
        for text in [
            "",
            "-oProxyCommand=true",
            "-v",
            "root@-oProxyCommand=true",
            "-l@fra1",
            "ssh://-oProxyCommand=true",
            "ssh://root@-v",
            "ssh://",
            "@fra1",
            "root@",
            "a@-v@fra1",
            "root@:22",
            "fra1 true",
            "fra1;true",
            "$(true)",
            "`true`",
            "fra1\nHost *",
            "fra1\0",
            "fra1/web",
            "/fra1",
            "https://fra1",
        ] {
            text.parse::<Destination>().unwrap_err();
        }
        "a".repeat(MAX_LENGTH + 1)
            .parse::<Destination>()
            .unwrap_err();
    }

    proptest! {
        #[test]
        fn no_destination_is_an_option(text in "(ssh://)?[-a@/:]{0,6}") {
            if let Ok(destination) = text.parse::<Destination>() {
                let address = destination.as_str().trim_start_matches(SCHEME);
                prop_assert!(!destination.as_str().starts_with('-'));
                prop_assert!(!address.starts_with('-') && !address.contains("@-"), "{address}");
            }
        }
    }
}
