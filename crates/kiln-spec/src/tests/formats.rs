//! Tests of the formats of a spec, TOML and JSON.

use std::path::Path;
use std::slice;

use super::*;

#[test]
fn toml_and_json_are_equivalent() {
    check(EVERYTHING).unwrap();
    let mut spec = VmSpec::from_toml(&[EVERYTHING, REMAINING].concat()).unwrap();
    // This field and `panic_dump` are mutually exclusive.
    spec.lifecycle.panic_snapshot = Some("web.panic".into());
    spec.name_devices();
    let json = serde_json::to_string(&spec).unwrap();
    assert_eq!(VmSpec::from_json(&json).unwrap(), spec);
    // The spec contains each field of the schema.
    let json: Value = serde_json::from_str(&json).unwrap();
    let schema = VmSpec::json_schema();
    for (name, part) in schema["properties"].as_object().unwrap() {
        assert!(!json[name].is_null(), "{name} is missing");
        let Some(definition) = definition(&schema, part) else {
            continue;
        };
        // Some fields are mutually exclusive, so the lists have several entries.
        let actual = json[name]
            .as_array()
            .map_or(slice::from_ref(&json[name]), Vec::as_slice);
        for field in definition["properties"].as_object().unwrap().keys() {
            let is_there = actual.iter().any(|item| !item[field].is_null());
            assert!(is_there, "{name}.{field} is missing");
        }
    }
}

/// Returns the schema definition for a field that contains an object or a list of objects.
fn definition<'a>(schema: &'a Value, part: &Value) -> Option<&'a Value> {
    let choices = part["anyOf"].as_array().and_then(|choices| choices.first());
    let references = [Some(part), part.get("items"), choices];
    let reference = references
        .into_iter()
        .flatten()
        .find_map(|part| part["$ref"].as_str())?;
    schema.pointer(reference.strip_prefix('#')?)
}

#[test]
fn a_client_accepts_responses_of_a_newer_version() {
    let text = json!({
        "boot": { "kernel": "/vmlinux", "splash": "/logo" },
        "vsock": { "cid": 3, "host_ports": { "5000": "/agent" }, "kind": "new" },
        "disks": [{ "path": "/a", "cache": { "size": 1 } }],
        "tpm": {},
    });
    let text = text.to_string();
    let spec: VmSpec = read_json(text.as_bytes(), UnknownFields::Ignore).unwrap();
    assert_eq!(spec.boot.kernel, Some("/vmlinux".into()));
    assert_eq!(spec.disks[0].path, Path::new("/a"));
    assert_eq!(spec.vsock.unwrap().host_ports[&5000], Path::new("/agent"));
    // Known fields are still validated.
    let wrong = br#"{ "cpu": { "count": "two", "new": 1 } }"#;
    let error = read_json::<VmSpec>(wrong, UnknownFields::Ignore).unwrap_err();
    assert_eq!(error.pointer(), "/cpu/count");
    assert!(VmSpec::from_json(&text).is_err());
}

#[test]
fn a_field_must_not_occur_twice() {
    let text = br#"{"boot": {"kernel": "/first", "kernel": "/second"}}"#;
    let error = read_json::<VmSpec>(text, UnknownFields::Refuse).unwrap_err();
    assert_eq!(error.pointer(), "/boot/kernel", "{error}");
}
