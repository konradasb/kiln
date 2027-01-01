//! Flags with fields of a document as their value, such as `--disk path=data.img,read_only=true`.
//!
//! The fields are inserted into the document, which is then parsed like a file. Flags and files
//! therefore have the same rules and the same errors.

use std::str::FromStr;

use serde_json::{Map, Value};

/// A field and its value, such as `cpu.count=2`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Field {
    /// The names on the path to the field.
    pub(crate) path: Vec<String>,
    /// The value.
    pub(crate) value: Value,
}

/// Several fields, or only the value of the main field: `path=a.img,read_only=true`, or `a.img`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Fields {
    /// The value of the main field.
    Main(String),
    /// The fields by name.
    Named(Vec<Field>),
}

/// The error for a flag without a value for a field.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("`{0}` is not a field with a value, such as `read_only=true`")]
pub(crate) struct NoField(pub(crate) String);

impl FromStr for Field {
    type Err = NoField;

    fn from_str(text: &str) -> Result<Self, NoField> {
        let (path, value) = text
            .split_once('=')
            .ok_or_else(|| NoField(text.to_owned()))?;
        Ok(Self {
            path: path.split('.').map(str::to_owned).collect(),
            value: serde_json::from_str(value).unwrap_or_else(|_| value.into()),
        })
    }
}

impl FromStr for Fields {
    type Err = NoField;

    fn from_str(text: &str) -> Result<Self, NoField> {
        if text.contains('=') {
            let fields = text.split(',').map(str::parse);
            fields.collect::<Result<_, _>>().map(Self::Named)
        } else {
            Ok(Self::Main(text.to_owned()))
        }
    }
}

impl Fields {
    /// Inserts the fields into a table. `main` is the name of the main field.
    pub(crate) fn put_into(&self, table: &mut Value, main: &str) {
        match self {
            Self::Main(value) => put(table, &[main], value.as_str().into()),
            Self::Named(fields) => {
                for field in fields {
                    put(table, &field.path, field.value.clone());
                }
            }
        }
    }

    /// Returns a table with the fields.
    pub(crate) fn to_table(&self, main: &str) -> Value {
        let mut table = Value::Object(Map::new());
        self.put_into(&mut table, main);
        table
    }
}

/// Inserts the host sides of the vsock device and the serial console into the document of a spec or
/// of overrides.
pub(crate) fn put_host_sides(
    document: &mut Value,
    vsock: Option<&Fields>,
    serial: Option<&Fields>,
) {
    for (table, main, fields) in [("vsock", "socket", vsock), ("serial", "output", serial)] {
        if let Some(fields) = fields {
            fields.put_into(child(document, table), main);
        }
    }
}

/// Sets the value at a path in a document.
pub(crate) fn put(document: &mut Value, path: &[impl AsRef<str>], value: Value) {
    let place = path
        .iter()
        .fold(document, |parent, name| child(parent, name.as_ref()));
    *place = value;
}

/// Returns a field of a table by its name, or an entry of a list by its index. A parent of another
/// type becomes a table. The validation of the document then reports the error.
pub(crate) fn child<'parent>(parent: &'parent mut Value, name: &str) -> &'parent mut Value {
    let entries = parent.as_array().map_or(0, Vec::len);
    if let Some(index) = name.parse().ok().filter(|index: &usize| *index < entries) {
        return &mut parent[index];
    }
    if !parent.is_object() {
        *parent = Map::new().into();
    }
    &mut parent[name]
}

/// Converts the text values of `lists`, the fields with a list as their value, to lists.
///
/// Commas separate the fields of a flag, so `+` separates the entries of a list. An empty list
/// requires JSON. A single number, as in `ports=80`, becomes a text entry too. The error then
/// describes the entry and not the list.
pub(crate) fn split_lists(table: &mut Value, lists: &[&str]) {
    for field in lists {
        let entries = match table.get(*field) {
            Some(Value::String(entries)) => entries.clone(),
            Some(Value::Number(entry)) => entry.to_string(),
            _ => continue,
        };
        table[*field] = entries.split('+').map(Value::from).collect();
    }
}
