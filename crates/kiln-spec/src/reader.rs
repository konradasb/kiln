//! A deserializer for JSON values with precise errors.
//!
//! The errors of `serde_json` do not contain the location of the field. This deserializer adds the
//! location to each error, and preserves the structured cause.

mod tree;

use std::borrow::Cow;
use std::iter::Enumerate;
use std::vec;

use crate::SpecError;
use crate::error::{Problem, Step};
use serde::de::value::CowStrDeserializer;
use serde::de::{
    DeserializeOwned, DeserializeSeed, Deserializer, Error, IntoDeserializer, MapAccess, SeqAccess,
    Unexpected, Visitor,
};
use serde::forward_to_deserialize_any;
use serde_json::Value;

use tree::{Field, Tree};

/// The treatment of unknown fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnknownFields {
    /// An unknown field is an error, so that typing errors in requests are detected.
    Refuse,
    /// An unknown field is ignored, so that a client accepts responses of a newer Kiln version.
    Ignore,
}

/// Parses a JSON document, such as a request with a spec. Errors contain the location of the
/// invalid field.
///
/// # Errors
///
/// Fails if the text is not valid JSON, or for the same reasons as [`read_value`].
pub fn read_json<T: DeserializeOwned>(
    text: &[u8],
    unknown_fields: UnknownFields,
) -> Result<T, SpecError> {
    let tree = serde_json::from_slice(text).map_err(|error| {
        let message = error.to_string();
        SpecError::new(Problem::Syntax { message })
    })?;
    read_tree(tree, unknown_fields)
}

/// Converts a JSON value to a document. Errors contain the location of the invalid field.
///
/// Types that use this function must not also use the deserializer of `serde_json`, because the
/// compiler generates the code of a type separately for each deserializer. See decision 0045.
///
/// # Errors
///
/// Fails for an invalid value, and for an unknown field with [`UnknownFields::Refuse`].
pub fn read_value<T: DeserializeOwned>(
    value: Value,
    unknown_fields: UnknownFields,
) -> Result<T, SpecError> {
    read_tree(value.into(), unknown_fields)
}

/// Converts a tree to a document.
fn read_tree<T: DeserializeOwned>(
    tree: Tree<'_>,
    unknown_fields: UnknownFields,
) -> Result<T, SpecError> {
    T::deserialize(Reader {
        value: tree,
        unknown: unknown_fields,
    })
}

/// The deserializer of a value.
#[derive(Debug)]
struct Reader<'text> {
    /// The value.
    value: Tree<'text>,
    /// The treatment of unknown fields in this value and in nested values.
    unknown: UnknownFields,
}

impl<'de> Deserializer<'de> for Reader<'de> {
    type Error = SpecError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, SpecError> {
        let unknown = self.unknown;
        match self.value {
            Tree::Null => visitor.visit_unit(),
            Tree::Bool(value) => visitor.visit_bool(value),
            Tree::Unsigned(number) => visitor.visit_u64(number),
            Tree::Signed(number) => visitor.visit_i64(number),
            Tree::Float(number) => visitor.visit_f64(number),
            Tree::String(Cow::Borrowed(text)) => visitor.visit_borrowed_str(text),
            Tree::String(Cow::Owned(text)) => visitor.visit_string(text),
            Tree::Array(entries) => visitor.visit_seq(Entries {
                remaining: entries.into_iter().enumerate(),
                unknown,
            }),
            Tree::Object(fields) => visitor.visit_map(Fields {
                remaining: fields.into_iter(),
                current: None,
                unknown,
            }),
        }
    }

    /// Deserializes a struct, whose field names are known.
    fn deserialize_struct<V: Visitor<'de>>(
        mut self,
        _name: &'static str,
        known: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, SpecError> {
        if let (UnknownFields::Ignore, Tree::Object(fields)) = (self.unknown, &mut self.value) {
            fields.retain(|(name, _)| known.contains(&&**name));
        }
        self.deserialize_any(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, SpecError> {
        match self.value {
            Tree::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    /// Deserializes an enum, which is always a string.
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, SpecError> {
        match self.value {
            Tree::String(text) => {
                let text: CowStrDeserializer<'_, SpecError> = text.into_deserializer();
                visitor.visit_enum(text)
            }
            other => Err(SpecError::invalid_type(unexpected(&other), &"a string")),
        }
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes
        byte_buf unit unit_struct newtype_struct seq tuple tuple_struct map
        identifier ignored_any
    }
}

/// Converts a value for an error message.
fn unexpected<'tree>(tree: &'tree Tree<'_>) -> Unexpected<'tree> {
    match tree {
        Tree::Null => Unexpected::Unit,
        Tree::Bool(value) => Unexpected::Bool(*value),
        Tree::Unsigned(_) | Tree::Signed(_) | Tree::Float(_) => Unexpected::Other("a number"),
        Tree::String(text) => Unexpected::Str(text),
        Tree::Array(_) => Unexpected::Seq,
        Tree::Object(_) => Unexpected::Map,
    }
}

/// The deserializer of list entries.
struct Entries<'text> {
    /// The remaining entries.
    remaining: Enumerate<vec::IntoIter<Tree<'text>>>,
    /// The treatment of unknown fields in nested values.
    unknown: UnknownFields,
}

impl<'de> SeqAccess<'de> for Entries<'de> {
    type Error = SpecError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, SpecError> {
        let Some((position, value)) = self.remaining.next() else {
            return Ok(None);
        };
        let entry = seed.deserialize(Reader {
            value,
            unknown: self.unknown,
        });
        entry
            .map(Some)
            .map_err(|error| error.within(Step::Entry(position)))
    }
}

/// The deserializer of the fields of an object.
struct Fields<'text> {
    /// The remaining fields.
    remaining: vec::IntoIter<Field<'text>>,
    /// The field whose name has been read, but not its value.
    current: Option<Field<'text>>,
    /// The treatment of unknown fields in nested values.
    unknown: UnknownFields,
}

impl<'de> MapAccess<'de> for Fields<'de> {
    type Error = SpecError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, SpecError> {
        let Some((name, value)) = self.remaining.next() else {
            return Ok(None);
        };
        let key = seed
            .deserialize(FieldName(&name))
            .map_err(|error| error.within_field(&name))?;
        self.current = Some((name, value));
        Ok(Some(key))
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, SpecError> {
        let Some((name, value)) = self.current.take() else {
            return Err(SpecError::custom(
                "the value was requested before the field name",
            ));
        };
        let field = seed.deserialize(Reader {
            value,
            unknown: self.unknown,
        });
        field.map_err(|error| error.within_field(&name))
    }
}

/// The deserializer of a field name. The name is a string, but can represent a number, such as a
/// port.
struct FieldName<'a>(&'a str);

impl<'de> Deserializer<'de> for FieldName<'_> {
    type Error = SpecError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, SpecError> {
        visitor.visit_str(self.0)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, SpecError> {
        match self.0.parse() {
            Ok(number) => visitor.visit_u32(number),
            Err(_) => Err(SpecError::invalid_type(Unexpected::Str(self.0), &visitor)),
        }
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u64 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map
        struct enum identifier ignored_any
    }
}
