//! The metadata document of a guest.

mod limited_document;

use kiln_units::ByteSize;
use serde_json::{Map, Value};

use crate::{NetworkSpec, SpecError};

pub(crate) use limited_document::within_limit;

/// The metadata document, which is any JSON object. The guest reads its values over HTTP, at paths
/// such as `/latest/meta-data/hostname`.
pub type Metadata = Map<String, Value>;

/// The maximum size as JSON. The limit is low because several responses with the complete document
/// can be in progress.
const MAX_SIZE: ByteSize = ByteSize::from_kib(64);

/// The field name with which the TOML library represents a date. JSON has no date type.
const TOML_DATE: &str = "$__toml_private_datetime";

/// Checks the metadata of a guest with these network cards.
pub(crate) fn check(metadata: &Metadata, networks: &[NetworkSpec]) -> Result<(), SpecError> {
    if networks.is_empty() {
        return Err(SpecError::invalid(
            "the guest reads the metadata over a network card, but the VM has none: add one, for \
             example with `--net`",
        ));
    }
    let mut size = 2;
    for (name, value) in metadata {
        if has_date(value) {
            let error = SpecError::invalid("a date must be a string: put quotes around it");
            return Err(error.within_field(name));
        }
        // Two quotation marks, a colon and a comma.
        size += name.len() + value.to_string().len() + 4;
    }
    if ByteSize::from_usize(size) > MAX_SIZE {
        let message =
            format!("the document has {size} bytes as JSON, but the maximum is {MAX_SIZE}");
        return Err(SpecError::invalid(message));
    }
    Ok(())
}

/// Returns whether a value contains a TOML date.
fn has_date(value: &Value) -> bool {
    match value {
        Value::Array(entries) => entries.iter().any(has_date),
        Value::Object(fields) => fields.contains_key(TOML_DATE) || fields.values().any(has_date),
        _ => false,
    }
}
