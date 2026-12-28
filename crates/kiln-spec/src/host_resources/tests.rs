//! Tests of the resources of a spec, and of the marks in the schema.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::*;
use crate::tests::{EVERYTHING, REMAINING};
use crate::{HugePages, Metadata, RateLimitSpec};

/// The key of a mark in the schema.
const MARK: &str = "x-kiln-host-resource";

/// The uses of host resources, by the path of the field without the positions in lists.
type Uses = BTreeMap<String, BTreeSet<String>>;

/// Returns a spec with these fields, whose devices have IDs.
fn spec(fields: Value) -> VmSpec {
    let mut spec = VmSpec::from_value(fields).unwrap();
    spec.name_devices();
    spec
}

/// Returns specs that together use each field in each possible way.
fn specs() -> [VmSpec; 3] {
    let mut everything = VmSpec::from_toml(&[EVERYTHING, REMAINING].concat()).unwrap();
    everything.lifecycle.panic_snapshot = Some("web.panic".into());
    everything.boot.firmware = Some("firmware.fd".into());
    let others = spec(json!({
        "disks": [
            { "path": "/writable" },
            { "path": "/a", "overlay": "/b", "layers": ["/s/image"], "layer_server": { "socket": "/s" } },
        ],
        "networks": [{ "tap": "tap0", "vhost": true }],
        "shares": [{ "path": "/a", "read_only": true }, { "path": "/b" }],
        "pmem": [{ "path": "/writable" }],
        "serial": { "output": "fifo", "path": "/fifo" },
    }));
    [everything, others, VmSpec::default()]
}

/// Calls `visit` for each field of a schema, with the path of the field.
fn visit_fields(schema: &Value, part: &Value, path: &str, visit: &mut impl FnMut(&str, &Value)) {
    if let Some(reference) = part["$ref"].as_str() {
        let definition = schema.pointer(reference.strip_prefix('#').unwrap());
        visit_fields(schema, definition.unwrap(), path, visit);
    }
    let entries = [part.get("items"), part.get("additionalProperties")];
    for entry in entries.into_iter().flatten() {
        visit_fields(schema, entry, path, visit);
    }
    for choice in part["anyOf"].as_array().into_iter().flatten() {
        visit_fields(schema, choice, path, visit);
    }
    for (name, field) in part["properties"].as_object().into_iter().flatten() {
        let path = format!("{path}/{name}");
        visit(&path, field);
        visit_fields(schema, field, &path, visit);
    }
}

/// Returns the marks in the schema: those of resources with a name, and the fields with a quantity.
fn marks() -> (Uses, BTreeSet<String>) {
    let (mut uses, mut quantities) = (Uses::new(), BTreeSet::new());
    let schema = VmSpec::json_schema();
    visit_fields(&schema, &schema, "", &mut |path, field| {
        for mark in field[MARK].as_array().into_iter().flatten() {
            if mark["access"].is_null() {
                quantities.insert(path.to_owned());
            } else {
                let marks = uses.entry(path.to_owned()).or_default();
                assert!(marks.insert(mark.to_string()), "{path} has a mark twice");
            }
        }
    });
    (uses, quantities)
}

#[test]
fn the_schema_marks_each_named_resource() {
    let mut found = Uses::new();
    for spec in specs() {
        for (part, resources) in spec.host_resources().named {
            for HostResource { field, usage, .. } in resources {
                let is_name = |step: &&str| step.parse::<u32>().is_err();
                let field: Vec<_> = field.split('/').filter(is_name).collect();
                let path = format!("/{}{}", part.section, field.join("/"));
                let usage = serde_json::to_value(usage).unwrap().to_string();
                found.entry(path).or_default().insert(usage);
            }
        }
    }
    assert_eq!(found, marks().0);
}

/// A new path without a mark appears here. If it is no resource of the host, add it to the list.
#[test]
fn text_fields_without_a_mark_are_known() {
    let schema = VmSpec::json_schema();
    let mut unmarked = BTreeSet::new();
    visit_fields(&schema, &schema, "", &mut |path, field| {
        let content = field.get("items").unwrap_or(field);
        let kinds = &content["type"];
        let is_text = *kinds == "string"
            || kinds
                .as_array()
                .is_some_and(|kinds| kinds.contains(&json!("string")));
        // A pattern restricts sizes and MAC addresses, and `enum` the names of choices.
        let is_free = content["pattern"].is_null() && content["enum"].is_null();
        if is_text && is_free && field[MARK].is_null() {
            unmarked.insert(path.to_owned());
        }
    });
    let expected = [
        "/boot/arguments",
        "/boot/extra_arguments",
        "/cpu/profile/features",
        "/cpu/profile/without",
        "/disks/id",
        "/disks/rate_limit_group",
        "/host_devices/id",
        "/name",
        "/networks/id",
        "/networks/rate_limit_group",
        "/networks/reach",
        "/pmem/id",
        "/shares/tag",
        "/vhost_user/id",
    ];
    assert_eq!(unmarked, expected.map(str::to_owned).into());
}

#[test]
fn quantities_are_the_maximum_while_the_vm_runs() {
    let quantities = |fields| {
        let HostResources {
            vcpus,
            memory,
            reserved_page_size,
            ..
        } = spec(fields).host_resources();
        (vcpus, memory, reserved_page_size)
    };
    let mib = ByteSize::from_mib;
    let fixed = json!({ "cpu": { "count": 2 }, "memory": { "size": "1GiB" } });
    assert_eq!(quantities(fixed), (2, mib(1024), None));
    let growing = json!({
        "cpu": { "count": 2, "max": 8 },
        "memory": { "size": "1GiB", "max": "4GiB" },
    });
    assert_eq!(quantities(growing), (8, mib(4096), None));
    let reserved = json!({ "memory": { "size": "1GiB", "huge_pages": "reserved-2MiB" } });
    assert_eq!(quantities(reserved), (1, mib(1024), Some(mib(2))));
    let expected = [
        "/cpu/count",
        "/cpu/max",
        "/memory/huge_pages",
        "/memory/max",
        "/memory/size",
    ];
    assert_eq!(marks().1, expected.map(str::to_owned).into());
}

#[test]
fn a_resource_has_the_name_from_its_field() {
    let spec = spec(json!({
        "disks": [{ "id": "root", "path": "/s", "read_only": true, "server": { "image": "web" } }],
        "networks": [{ "backend": "user", "ports": ["8080:80"] }],
        "serial": { "output": "none" },
    }));
    let resources = spec.host_resources();
    let of = |section: &str, device: &str| {
        let part = SpecPart {
            section: section.to_owned(),
            device: Some(device.to_owned()),
        };
        resources.named[&part].clone()
    };
    let resource = |field: &str, usage, name: &str| HostResource {
        field: field.to_owned(),
        usage,
        name: name.into(),
    };
    let disk = [
        resource("/path", HostUse::CONNECT, "/s"),
        resource("/server/image", HostUse::READ_IMAGE, "web"),
    ];
    assert_eq!(of("disks", "root"), disk);
    let card = [
        resource("/backend", HostUse::CREATE_NETWORK, "user"),
        resource("/ports/0", HostUse::PUBLISH_PORT, "8080:80"),
    ];
    assert_eq!(of("networks", "net0"), card);
    assert_eq!(resources.named.len(), 2);
}

/// The fields of a VM with several devices.
fn with_devices() -> Value {
    json!({
        "cpu": { "count": 1, "max": 4 },
        "memory": { "size": "1GiB", "max": "2GiB" },
        "balloon": {},
        "disks": [
            { "id": "root", "path": "/root", "overlay": "/overlay" },
            { "id": "data", "path": "/data", "read_only": true },
        ],
        "networks": [{ "id": "lan", "backend": "automatic" }],
        "shares": [{ "tag": "source", "path": "/source", "read_only": true }],
        "vsock": { "socket": "/vsock" },
        "serial": { "output": "file", "path": "/log" },
    })
}

/// Returns whether the resources of `with_devices` cover those of the same VM after a change.
fn covers(change: impl FnOnce(&mut VmSpec)) -> bool {
    let available = spec(with_devices());
    let mut changed = available.clone();
    change(&mut changed);
    let (changed, available) = (changed.host_resources(), available.host_resources());
    changed.are_covered_by(&available)
}

#[test]
fn settings_that_can_change_while_the_vm_runs_need_no_other_resources() {
    let limit = RateLimitSpec {
        operations: Some(5),
        ..RateLimitSpec::default()
    };
    assert!(covers(|_| {}));
    assert!(covers(|spec| spec.cpu.count = 3));
    assert!(covers(|spec| spec.memory.size = ByteSize::from_mib(1536)));
    assert!(covers(
        |spec| spec.balloon.as_mut().unwrap().size = ByteSize::from_mib(64)
    ));
    assert!(covers(|spec| spec.disks[0].rate_limit = Some(limit)));
    assert!(covers(|spec| spec.networks[0].reach = Some(Vec::new())));
    assert!(covers(|spec| spec.serial.rate_limit = Some(limit)));
    assert!(covers(|spec| spec.metadata = Some(Metadata::new())));
    // The guest can release a removable device at any time, and the positions of the others change.
    assert!(covers(|spec| drop(spec.disks.remove(0))));
    assert!(covers(|spec| spec.networks.clear()));
}

#[test]
fn another_resource_or_use_is_not_covered() {
    let changes: [fn(&mut VmSpec); 14] = [
        |spec| spec.cpu.max = Some(5),
        |spec| spec.memory.max = None,
        |spec| spec.memory.huge_pages = HugePages::Reserved2Mib,
        |spec| spec.boot.kernel = Some("/other".into()),
        |spec| spec.disks[1].path = "/other".into(),
        |spec| spec.disks[1].read_only = false,
        |spec| spec.disks[0].overlay = None,
        |spec| spec.disks[0].layers.push("/other".into()),
        |spec| spec.disks[0].id = Some("other".to_owned()),
        |spec| spec.disks.extend(spec.disks.clone()),
        |spec| spec.networks[0].backend = NetworkBackend::User,
        |spec| spec.shares[0].read_only = false,
        |spec| spec.vsock.as_mut().unwrap().socket = Some("/other".into()),
        |spec| spec.serial.output = SerialOutput::Fifo,
    ];
    for (position, change) in changes.into_iter().enumerate() {
        assert!(!covers(change), "change {position}");
    }
}
