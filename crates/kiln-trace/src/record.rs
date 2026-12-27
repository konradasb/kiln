//! A completed span, in the JSON encoding of OTLP.
//!
//! The process of a VM and the exporter use the same type. The exporter parses what it receives,
//! because a guest may have compromised the other process.

use std::borrow::Cow;
use std::num::ParseIntError;

use serde::{Deserialize, Serialize};

use crate::context::{SpanId, TraceId};

/// The maximum size of a serialised span, in bytes.
pub const MAX_RECORD_SIZE: usize = 8 << 10;

/// The maximum length of an attribute, in bytes. A span with all its attributes is therefore
/// smaller than [`MAX_RECORD_SIZE`].
const MAX_TEXT_LENGTH: usize = 512;

/// The status code of a failed operation.
const FAILED: u8 = 2;

/// A completed span.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpanRecord {
    /// The trace.
    pub trace_id: TraceId,
    /// The ID of the span.
    pub span_id: SpanId,
    /// The parent, unless the span is the first one of its trace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_span_id: Option<SpanId>,
    /// The name of the operation.
    pub name: Cow<'static, str>,
    /// The kind.
    pub kind: SpanKind,
    /// The start time.
    pub start_time_unix_nano: UnixNanoseconds,
    /// The end time.
    pub end_time_unix_nano: UnixNanoseconds,
    /// The attributes.
    #[serde(default)]
    pub attributes: Vec<Attribute>,
    /// The status, if the operation has failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
}

/// The kind of a span. The numbers are those of OTLP.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(into = "u8", try_from = "u8")]
pub enum SpanKind {
    /// An operation within a program.
    Internal,
    /// The processing of a request.
    Server,
    /// A request to another program.
    Client,
}

/// A time since 1970 in nanoseconds. In JSON, OTLP represents 64-bit numbers as strings.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(into = "String", try_from = "String")]
pub struct UnixNanoseconds(pub u64);

/// An attribute of a span.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Attribute {
    /// The name.
    pub key: Cow<'static, str>,
    /// The value.
    pub value: AttributeValue,
}

/// The value of an attribute.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AttributeValue {
    /// A text.
    StringValue(String),
    /// A number, as a string.
    IntValue(String),
}

/// The status of a span.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    /// The status code.
    code: u8,
}

impl Status {
    /// The status of a failed operation. It has no message, because an error message can contain
    /// parts of a request.
    pub(crate) const ERROR: Self = Self { code: FAILED };
}

impl From<SpanKind> for u8 {
    fn from(kind: SpanKind) -> Self {
        match kind {
            SpanKind::Internal => 1,
            SpanKind::Server => 2,
            SpanKind::Client => 3,
        }
    }
}

impl TryFrom<u8> for SpanKind {
    type Error = &'static str;

    fn try_from(number: u8) -> Result<Self, Self::Error> {
        match number {
            1 => Ok(Self::Internal),
            2 => Ok(Self::Server),
            3 => Ok(Self::Client),
            _ => Err("unknown kind of span"),
        }
    }
}

impl From<UnixNanoseconds> for String {
    fn from(time: UnixNanoseconds) -> Self {
        time.0.to_string()
    }
}

impl TryFrom<String> for UnixNanoseconds {
    type Error = ParseIntError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse().map(Self)
    }
}

impl From<&str> for AttributeValue {
    fn from(text: &str) -> Self {
        let end = text.floor_char_boundary(MAX_TEXT_LENGTH);
        Self::StringValue(text.get(..end).unwrap_or_default().to_owned())
    }
}

impl From<u64> for AttributeValue {
    fn from(number: u64) -> Self {
        Self::IntValue(number.to_string())
    }
}
