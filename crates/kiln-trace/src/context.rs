//! The identity of a span, and its representation in the header `traceparent` of W3C Trace Context.

use std::fmt::{self, Display, Formatter};
use std::num::{NonZeroU64, NonZeroU128};

use kiln_random::random_bytes;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The length of a `traceparent` of version 0.
const LENGTH: usize = 55;

/// The flag of a trace whose spans are recorded.
const SAMPLED: u8 = 1;

/// The ID of a trace.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TraceId(NonZeroU128);

/// The ID of a span.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SpanId(NonZeroU64);

/// The position in a trace at which new spans are added.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TraceContext {
    /// The trace.
    pub trace: TraceId,
    /// The parent of new spans.
    pub span: SpanId,
    /// Whether the spans of the trace are recorded. The program that has started the trace decides
    /// this.
    pub is_sampled: bool,
}

impl TraceId {
    /// Returns a random ID, or `None` if the host cannot provide random numbers.
    pub(crate) fn random() -> Option<Self> {
        NonZeroU128::new(u128::from_ne_bytes(random_bytes().ok()?)).map(Self)
    }

    /// Parses the hexadecimal form.
    fn parse(text: &str) -> Option<Self> {
        let digits = lower_hexadecimal(text, 32)?;
        NonZeroU128::new(u128::from_str_radix(digits, 16).ok()?).map(Self)
    }
}

impl SpanId {
    /// Returns a random ID, or `None` if the host cannot provide random numbers.
    pub(crate) fn random() -> Option<Self> {
        NonZeroU64::new(u64::from_ne_bytes(random_bytes().ok()?)).map(Self)
    }

    /// Parses the hexadecimal form.
    fn parse(text: &str) -> Option<Self> {
        let digits = lower_hexadecimal(text, 16)?;
        NonZeroU64::new(u64::from_str_radix(digits, 16).ok()?).map(Self)
    }
}

impl TraceContext {
    /// Parses the value of a `traceparent`. Returns `None` for an invalid value, which the
    /// specification requires to be ignored.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim_ascii();
        let mut fields = text.splitn(5, '-');
        let version = lower_hexadecimal(fields.next()?, 2)?;
        let trace = TraceId::parse(fields.next()?)?;
        let span = SpanId::parse(fields.next()?)?;
        let flags = lower_hexadecimal(fields.next()?, 2)?;
        // A later version can have more fields.
        if version == "ff" || version == "00" && text.len() != LENGTH {
            return None;
        }
        let flags = u8::from_str_radix(flags, 16).ok()?;
        Some(Self {
            trace,
            span,
            is_sampled: flags & SAMPLED != 0,
        })
    }
}

/// Returns the text if it consists of this number of lower-case hexadecimal digits.
fn lower_hexadecimal(text: &str, length: usize) -> Option<&str> {
    let is_digit = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    (text.len() == length && text.bytes().all(is_digit)).then_some(text)
}

impl Display for TraceId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:032x}", self.0)
    }
}

impl Display for SpanId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:016x}", self.0)
    }
}

/// Formats the value of a `traceparent`.
impl Display for TraceContext {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let flags = if self.is_sampled { SAMPLED } else { 0 };
        write!(formatter, "00-{}-{}-{flags:02x}", self.trace, self.span)
    }
}

impl Serialize for TraceId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl Serialize for SpanId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for TraceId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| D::Error::custom("invalid trace ID"))
    }
}

impl<'de> Deserialize<'de> for SpanId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| D::Error::custom("invalid span ID"))
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// The example of the specification.
    const EXAMPLE: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    #[test]
    fn a_context_has_the_same_text_after_parsing() {
        let context = TraceContext::parse(EXAMPLE).unwrap();
        assert!(context.is_sampled);
        assert_eq!(context.to_string(), EXAMPLE);
        let unsampled = EXAMPLE.replace("-01", "-00");
        let context = TraceContext::parse(&unsampled).unwrap();
        assert!(!context.is_sampled);
        assert_eq!(context.to_string(), unsampled);
        // Only the lowest flag is known.
        let flags = TraceContext::parse(&EXAMPLE.replace("-01", "-03")).unwrap();
        assert_eq!(flags.to_string(), EXAMPLE);
    }

    #[test]
    fn a_later_version_can_have_more_fields() {
        let later = EXAMPLE.replacen("00", "01", 1);
        for text in [later.clone(), format!("{later}-more-fields")] {
            assert_eq!(TraceContext::parse(&text), TraceContext::parse(EXAMPLE));
        }
    }

    #[test]
    fn an_invalid_context_is_ignored() {
        let zero_trace = EXAMPLE.replace("4bf92f3577b34da6a3ce929d0e0e4736", &"0".repeat(32));
        let zero_span = EXAMPLE.replace("00f067aa0ba902b7", &"0".repeat(16));
        for text in [
            "",
            "00",
            &zero_trace,
            &zero_span,
            &EXAMPLE.to_uppercase(),
            &format!("{EXAMPLE}-00"),
            &EXAMPLE.replacen("00", "ff", 1),
            &EXAMPLE.replace("4bf9", "+bf9"),
            &EXAMPLE.replace("-01", "-1"),
            &EXAMPLE.replacen("00", "01", 1).replace("-01", "-01x"),
        ] {
            assert_eq!(TraceContext::parse(text), None, "{text}");
        }
    }

    proptest! {
        #[test]
        fn any_text_is_parsed_without_a_panic(text in ".{0,80}") {
            if let Some(context) = TraceContext::parse(&text) {
                prop_assert_eq!(TraceContext::parse(&context.to_string()), Some(context));
            }
        }
    }
}
