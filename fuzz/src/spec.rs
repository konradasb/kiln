//! The spec of a VM.

use std::path::Path;

use kiln_spec::{SpecError, SpecOverrides, UnknownFields, VmSpec, read_json};
use serde_json::{Value, json};

/// Parses arbitrary text as TOML and as JSON. An accepted spec is unchanged after serialization and
/// parsing.
pub fn spec(data: &[u8]) {
    check(read_json(data, UnknownFields::Refuse));
    check(read_json(data, UnknownFields::Ignore));
    if let Ok(text) = str::from_utf8(data) {
        check(VmSpec::from_toml(text));
    }
    if let Ok(value) = serde_json::from_slice(data) {
        check_overrides(value);
    }
}

/// Checks that overrides change nothing visible to the guest.
fn check_overrides(value: Value) {
    let overrides = match SpecOverrides::from_value(value) {
        Ok(overrides) => overrides,
        Err(error) => {
            check_error(&error);
            return;
        }
    };
    let written = serde_json::to_value(&overrides).unwrap();
    assert_eq!(SpecOverrides::from_value(written).unwrap(), overrides);
    let mut spec = saved_spec();
    let before = seen_by_guest(&spec);
    if let Err(error) = overrides.apply_to(&mut spec) {
        check_error(&error);
    }
    assert_eq!(seen_by_guest(&spec), before);
}

/// Returns the spec of a saved VM. Its devices have short IDs, which a fuzzer finds easily.
fn saved_spec() -> VmSpec {
    let spec = json!({
        "boot": { "kernel": "/k" },
        "disks": [{ "id": "a", "path": "/a", "read_only": true }, { "id": "b", "path": "/b", "overlay": "/o" }],
        "networks": [{ "id": "n", "tap": "t", "mac": "06:00:00:00:00:01" }],
        "vsock": { "cid": 7, "socket": "/v" },
    });
    VmSpec::from_value(spec).unwrap()
}

/// Returns the parts of a spec that are visible to the guest.
fn seen_by_guest(spec: &VmSpec) -> Value {
    let disks = spec.disks.iter();
    let disks = disks.map(|disk| json!([disk.id, disk.read_only, disk.format]));
    let networks = spec.networks.iter();
    let networks = networks.map(|network| json!([network.id, network.mac]));
    json!({
        "cpu": spec.cpu,
        "memory": spec.memory,
        "arguments": [spec.boot.arguments, spec.boot.extra_arguments],
        "disks": disks.collect::<Vec<_>>(),
        "networks": networks.collect::<Vec<_>>(),
        "cid": spec.vsock.as_ref().map(|vsock| vsock.cid),
    })
}

/// Checks the result of a parser.
fn check(result: Result<VmSpec, SpecError>) {
    let mut spec = match result {
        Ok(spec) => spec,
        Err(error) => {
            check_error(&error);
            return;
        }
    };
    let text = serde_json::to_vec(&spec).unwrap();
    assert_eq!(
        read_json::<VmSpec>(&text, UnknownFields::Refuse).unwrap(),
        spec
    );
    spec.resolve_paths(Path::new("/images"));
    match spec.absolute_descriptors() {
        Ok(numbers) => assert_eq!(numbers, spec.descriptors()),
        // No relative path is left.
        Err(error) => assert!(error.to_string().ends_with("is empty"), "{error}"),
    }
    spec.name_devices();
    if let Err(error) = spec.validate() {
        check_error(&error);
    } else {
        let arguments = spec.kernel_arguments();
        assert!(!arguments.contains('\0'), "{arguments:?}");
    }
}

/// Checks that an error can be formatted.
fn check_error(error: &SpecError) {
    assert_ne!(error.to_string(), "");
    let pointer = error.pointer();
    assert!(pointer.is_empty() || pointer.starts_with('/'), "{pointer}");
    drop(error.fix());
}
