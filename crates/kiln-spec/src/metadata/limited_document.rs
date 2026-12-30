//! Deserialization of the metadata with a limited size.
//!
//! The state of an untrusted snapshot can contain a large document, and a JSON value can need about
//! 100 times the memory of its text. A check of the finished document would therefore be too late.

use std::fmt::{self, Formatter};

use serde::de::{
    Deserialize, DeserializeSeed, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor,
};
use serde_json::{Number, Value};

use super::{MAX_SIZE, Metadata};

/// Deserializes the field `metadata`. Fails if the document is certainly larger than [`MAX_SIZE`].
/// [`check`](super::check) measures the size exactly.
pub(crate) fn within_limit<'de, D: Deserializer<'de>>(
    source: D,
) -> Result<Option<Metadata>, D::Error> {
    let document = Option::<LimitedDocument>::deserialize(source)?;
    Ok(document.map(|LimitedDocument(metadata)| metadata))
}

/// A metadata document that is not much larger than the maximum.
struct LimitedDocument(Metadata);

impl<'de> Deserialize<'de> for LimitedDocument {
    fn deserialize<D: Deserializer<'de>>(source: D) -> Result<Self, D::Error> {
        source.deserialize_map(DocumentVisitor).map(Self)
    }
}

/// Reads a [`LimitedDocument`].
struct DocumentVisitor;

impl<'de> Visitor<'de> for DocumentVisitor {
    type Value = Metadata;

    fn expecting(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("a map")
    }

    fn visit_map<A: MapAccess<'de>>(self, access: A) -> Result<Metadata, A::Error> {
        let mut room = Room(Some(MAX_SIZE.as_usize()));
        let metadata = ValueReader(&mut room).fields(access)?;
        if room.is_exhausted() {
            let message = format!("the maximum size of `metadata` is {MAX_SIZE} as JSON");
            return Err(A::Error::custom(message));
        }
        Ok(metadata)
    }
}

/// The unused part of the maximum size, or `None` if the document exceeds it.
struct Room(Option<usize>);

impl Room {
    /// Takes the minimum size of a part of the document.
    fn take(&mut self, size: usize) {
        self.0 = self.0.and_then(|left| left.checked_sub(size));
    }

    /// Returns whether the document is too large.
    fn is_exhausted(&self) -> bool {
        self.0.is_none()
    }
}

/// Reads a value into the remaining room. The values after its end are read but not stored, so that
/// the error has the location of the document instead of that of an arbitrary value.
struct ValueReader<'room>(&'room mut Room);

impl ValueReader<'_> {
    /// Reads the fields of an object.
    fn fields<'de, A: MapAccess<'de>>(self, mut access: A) -> Result<Metadata, A::Error> {
        let Self(room) = self;
        let mut fields = Metadata::new();
        while let Some(name) = access.next_key::<String>()? {
            // Two quotation marks and a colon.
            room.take(name.len().saturating_add(3));
            let value = access.next_value_seed(ValueReader(room))?;
            if !room.is_exhausted() {
                fields.insert(name, value);
            }
        }
        Ok(fields)
    }

    /// Returns a value whose text has at least this size.
    fn sized(self, size: usize, value: impl Into<Value>) -> Value {
        self.0.take(size);
        value.into()
    }
}

impl<'de> DeserializeSeed<'de> for ValueReader<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, source: D) -> Result<Value, D::Error> {
        if self.0.is_exhausted() {
            return IgnoredAny::deserialize(source).map(|_| Value::Null);
        }
        source.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for ValueReader<'_> {
    type Value = Value;

    fn expecting(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_unit<E: Error>(self) -> Result<Value, E> {
        Ok(self.sized(4, Value::Null))
    }

    fn visit_bool<E: Error>(self, value: bool) -> Result<Value, E> {
        Ok(self.sized(4, value))
    }

    fn visit_u64<E: Error>(self, number: u64) -> Result<Value, E> {
        Ok(self.sized(1, number))
    }

    fn visit_i64<E: Error>(self, number: i64) -> Result<Value, E> {
        Ok(self.sized(1, number))
    }

    fn visit_f64<E: Error>(self, number: f64) -> Result<Value, E> {
        Ok(self.sized(
            1,
            Number::from_f64(number).map_or(Value::Null, Value::Number),
        ))
    }

    fn visit_str<E: Error>(self, text: &str) -> Result<Value, E> {
        self.visit_string(text.to_owned())
    }

    fn visit_string<E: Error>(self, text: String) -> Result<Value, E> {
        // Two quotation marks.
        Ok(self.sized(text.len().saturating_add(2), text))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut access: A) -> Result<Value, A::Error> {
        let Self(room) = self;
        // The brackets.
        room.take(2);
        let mut entries = Vec::new();
        while let Some(entry) = access.next_element_seed(ValueReader(room))? {
            if !room.is_exhausted() {
                entries.push(entry);
            }
        }
        Ok(Value::Array(entries))
    }

    fn visit_map<A: MapAccess<'de>>(self, access: A) -> Result<Value, A::Error> {
        // The braces.
        self.0.take(2);
        self.fields(access).map(Value::Object)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::VmSpec;

    /// Parses a spec with this metadata, like the machine state and like a request.
    fn parse(metadata: &str) -> [Result<Option<Metadata>, String>; 2] {
        let text = format!(r#"{{ "metadata": {metadata} }}"#);
        [
            serde_json::from_str::<VmSpec>(&text).map_err(|error| error.to_string()),
            VmSpec::from_json(&text).map_err(|error| error.to_string()),
        ]
        .map(|spec| spec.map(|spec| spec.metadata))
    }

    #[test]
    fn all_values_are_preserved() {
        let document = json!({
            "text": "a\n\u{e9}",
            "numbers": [0, u64::MAX, i64::MIN, 1.5],
            "others": [null, true, [], {}, { "nested": [{ "a": false }] }],
        });
        for parsed in parse(&document.to_string()) {
            assert_eq!(parsed.unwrap().map(Value::Object), Some(document.clone()));
        }
        for (text, expected) in [("{}", Some(Metadata::new())), ("null", None)] {
            for parsed in parse(text) {
                assert_eq!(parsed.unwrap(), expected);
            }
        }
        for error in parse("[]") {
            assert!(error.unwrap_err().contains("expected a "));
        }
    }

    #[test]
    fn a_document_that_is_too_large_is_refused() {
        let size = MAX_SIZE.as_usize();
        for entry in ["{}", "[]", "0", "null", "\"\"", r#"{"":{}}"#] {
            let entries = vec![entry; size].join(",");
            for error in parse(&format!(r#"{{ "a": [{entries}] }}"#)) {
                let error = error.unwrap_err();
                assert!(error.contains("size of `metadata` is 64KiB"), "{error}");
            }
        }
        let text = "a".repeat(size);
        for document in [
            format!(r#"{{ "a": "{text}" }}"#),
            format!(r#"{{ "{text}": 0 }}"#),
        ] {
            assert!(parse(&document).iter().all(Result::is_err));
        }
    }

    #[test]
    fn values_after_the_limit_are_not_stored() {
        let mut room = Room(Some(4));
        let entries = [json!(1), json!(2), json!(3), json!([4])];
        let read = ValueReader(&mut room).deserialize(json!(entries)).unwrap();
        assert_eq!(read, json!([1, 2]));
        assert!(room.is_exhausted());
    }
}
