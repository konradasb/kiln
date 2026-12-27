//! The JSON Schema of the spec, for editors and other tools.

use schemars::generate::SchemaSettings;
use schemars::{Schema, SchemaGenerator, json_schema};
use serde_json::Value;

use crate::VmSpec;

/// Returns the schema of the complete spec.
pub(crate) fn of_spec() -> Value {
    let generator = SchemaSettings::draft2020_12().into_generator();
    generator.into_root_schema_for::<VmSpec>().to_value()
}

/// Returns the schema of a size.
#[must_use]
pub fn size(_: &mut SchemaGenerator) -> Schema {
    json_schema!({ "type": "string", "pattern": "^[0-9]+ ?([KMGT]i)?B$" })
}

/// Returns the schema of the address of a PCI device.
pub(crate) fn pci_address(_: &mut SchemaGenerator) -> Schema {
    let pattern = "^([0-9A-Fa-f]{4,8}:)?[0-9A-Fa-f]{2}:[01][0-9A-Fa-f]\\.[0-7]$";
    json_schema!({ "type": "string", "pattern": pattern })
}

/// Returns the schema of a MAC address.
pub(crate) fn mac_address(_: &mut SchemaGenerator) -> Schema {
    json_schema!({ "type": "string", "pattern": "^([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}$" })
}
