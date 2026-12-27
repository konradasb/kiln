//! Domain names, and patterns for them.

use std::fmt::{self, Display, Formatter};

/// The maximum length of a name without the final dot (RFC 1035).
const MAX_NAME: usize = 253;

/// The maximum length of a label (RFC 1035).
const MAX_LABEL: usize = 63;

/// The replacement for all bytes that are not in [`is_common`]. No pattern contains it.
const UNCOMMON: char = '?';

/// A domain name in lower case and without the final dot.
#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct DomainName(Box<str>);

/// The names that a rule permits.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum NamePattern {
    /// `github.com`: only this name.
    Exactly(DomainName),
    /// `*.github.com`: all names below this one, but not the name itself.
    Below(DomainName),
}

/// Returns whether a byte is a letter, a digit, a hyphen or an underscore.
fn is_common(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
}

impl DomainName {
    /// Returns the name with these labels, as in a DNS message.
    ///
    /// A label can contain any byte, including a dot. The label `a.b` in front of `c` is different
    /// from the labels `a`, `b` and `c`, so uncommon bytes are replaced.
    pub(crate) fn from_labels(labels: &[&[u8]]) -> Self {
        let mut name = String::new();
        for label in labels {
            if !name.is_empty() {
                name.push('.');
            }
            name.extend(label.iter().map(|byte| {
                if is_common(*byte) {
                    char::from(byte.to_ascii_lowercase())
                } else {
                    UNCOMMON
                }
            }));
        }
        Self(name.into())
    }

    /// Returns a name from the state of a filter. The text is only ever compared.
    pub(crate) fn from_state(name: &str) -> Self {
        Self(name.into())
    }

    /// Returns the text of the name.
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    /// Parses a name in a rule. Returns `None` if the syntax is invalid.
    ///
    /// The last label is not a number, because the text is then an invalid address.
    fn parse(text: &str) -> Option<Self> {
        let is_label =
            |label: &str| (1..=MAX_LABEL).contains(&label.len()) && label.bytes().all(is_common);
        let last = text.rsplit('.').next()?;
        let is_number = last.bytes().all(|byte| byte.is_ascii_digit());
        let is_name = text.len() <= MAX_NAME && text.split('.').all(is_label) && !is_number;
        is_name.then(|| Self(text.to_ascii_lowercase().into()))
    }
}

impl NamePattern {
    /// Parses `github.com` or `*.github.com`. Returns `None` if the syntax is invalid.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        match text.strip_prefix("*.") {
            Some(parent) => DomainName::parse(parent).map(Self::Below),
            // A single word is more likely a misspelt keyword.
            None if !text.contains('.') => None,
            None => DomainName::parse(text).map(Self::Exactly),
        }
    }

    /// Returns whether the pattern permits a name.
    pub(crate) fn matches(&self, name: &DomainName) -> bool {
        match self {
            Self::Exactly(only) => name == only,
            Self::Below(parent) => {
                let rest = name.0.strip_suffix(&*parent.0);
                rest.is_some_and(|rest| rest.ends_with('.'))
            }
        }
    }
}

impl Display for NamePattern {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exactly(name) => formatter.write_str(&name.0),
            Self::Below(parent) => write!(formatter, "*.{}", parent.0),
        }
    }
}
