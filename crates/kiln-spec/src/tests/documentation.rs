//! Tests that the documentation describes the current spec.

use schemars::generate::SchemaSettings;

use super::*;

#[test]
fn the_documented_schema_is_up_to_date() {
    let expected = include_str!("../../../../docs/vm.schema.json");
    let actual = serde_json::to_string_pretty(&VmSpec::json_schema()).unwrap();
    assert!(
        actual == expected.trim_end(),
        "run `cargo run -p kiln -- config schema >docs/vm.schema.json`"
    );
}

#[test]
fn the_specs_in_the_documentation_are_valid() {
    let documents = [
        include_str!("../../../../docs/cpu-profiles.md"),
        include_str!("../../../../docs/crash-dumps.md"),
        include_str!("../../../../docs/disks.md"),
        include_str!("../../../../docs/firmware.md"),
        include_str!("../../../../docs/INTERFACE.md"),
        include_str!("../../../../docs/memory.md"),
        include_str!("../../../../docs/metadata.md"),
        include_str!("../../../../docs/nested-virtualization.md"),
        include_str!("../../../../docs/networks.md"),
        include_str!("../../../../docs/pci-passthrough.md"),
        include_str!("../../../../docs/pmem.md"),
        include_str!("../../../../docs/shared-directories.md"),
        include_str!("../../../../docs/snapshots.md"),
        include_str!("../../../../docs/vhost-user.md"),
        include_str!("../../../../docs/vsock.md"),
    ];
    for document in documents {
        for block in document.split("```toml\n").skip(1) {
            let (sample, _) = block.split_once("```").unwrap();
            let mut spec: toml::Table = sample.parse().unwrap();
            // Most guides show only the tables of their subject.
            let boot = toml::Table::from_iter([("kernel".to_owned(), "vmlinux".into())]);
            spec.entry("boot").or_insert(boot.into());
            let card = toml::Table::from_iter([("backend".to_owned(), "user".into())]);
            spec.entry("networks").or_insert(vec![card].into());
            let spec = VmSpec::from_value(serde_json::to_value(spec).unwrap());
            let checked = spec.and_then(|mut spec| {
                spec.name_devices();
                spec.validate()
            });
            checked.unwrap_or_else(|error| panic!("{error}:\n{sample}"));
        }
    }
}

#[test]
fn the_guide_to_snapshots_lists_all_overrides() {
    let guide = include_str!("../../../../docs/snapshots.md");
    let (_, table) = guide.split_once("| Table | Fields |\n").unwrap();
    let (table, _) = table.split_once("\n\n").unwrap();
    let schema = SchemaSettings::draft2020_12()
        .with(|settings| settings.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<SpecOverrides>()
        .to_value();
    for (name, field) in schema["properties"].as_object().unwrap() {
        let of_each = field.pointer("/additionalProperties/properties");
        let fields = field.get("properties").or(of_each);
        let fields = fields.or_else(|| field.pointer("/anyOf/0/properties"));
        // The fields without a table, and the tables whose fields the guide does not list.
        if ["name", "metadata", "rate_limits"].contains(&name.as_str()) {
            assert!(table.contains(&format!("`{name}`")), "`{name}` is missing");
            continue;
        }
        let row = table.lines().find(|row| {
            let name = format!("| `{name}");
            let rest = row.strip_prefix(&name);
            rest.is_some_and(|rest| rest.starts_with(['`', '.']))
        });
        let row = row.unwrap_or_else(|| panic!("the table `{name}` is missing"));
        for field in fields.unwrap().as_object().unwrap().keys() {
            assert!(
                row.contains(&format!("`{field}`")),
                "`{field}` is missing: {row}"
            );
        }
    }
}
