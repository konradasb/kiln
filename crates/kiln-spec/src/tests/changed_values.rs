//! Tests with the complete spec, in which some values are replaced by extreme ones.
//!
//! Random documents rarely pass the parser. These documents do, and reach the validation.

use proptest::prelude::*;

use super::*;

/// The additional memory that a client requests.
const GROWTH: ByteSize = ByteSize::from_gib(1);

/// Generates values at the limits of their types, and texts with a special meaning.
fn extreme_value() -> impl Strategy<Value = Value> {
    let numbers = prop::sample::select(vec![
        0,
        1,
        2,
        64,
        65,
        255,
        256,
        1 << 31,
        u64::from(u32::MAX),
        1 << 32,
        1 << 63,
        u64::MAX - 1,
        u64::MAX,
    ]);
    let texts = prop::sample::select(vec![
        "",
        ".",
        "..",
        "/",
        "../../etc/passwd",
        "a/b",
        "a\0b",
        "a\nb",
        "\u{1b}[2J",
        "é",
        "disk0",
        "storage",
        "/dev/fd/0",
        "/dev/fd/4294967295",
        "/dev/fd/4294967296",
        "0B",
        "1B",
        "512B",
        "4KiB",
        "2MiB",
        "16777215TiB",
        "18446744073709551615B",
        "18446744073709551616B",
        "ff:ff:ff:ff:ff:ff",
        "0.0.0.0:0:0",
        "automatic",
        "none",
        "stop",
    ]);
    prop_oneof![
        numbers.prop_map(Value::from),
        texts.prop_map(Value::from),
        Just(Value::Null),
        Just(json!(-1)),
        any::<bool>().prop_map(Value::from),
        Just(json!([])),
        Just(json!({})),
    ]
}

/// Returns a spec as a document.
fn document_of(sources: &[&str]) -> Value {
    let spec: toml::Table = sources.concat().parse().unwrap();
    serde_json::to_value(spec).unwrap()
}

/// Returns the locations of all values in a document.
fn locations(document: &Value, prefix: &str, found: &mut Vec<String>) {
    let entries: Vec<(String, &Value)> = match document {
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| (error::pointer_step(name), value))
            .collect(),
        Value::Array(entries) => entries
            .iter()
            .enumerate()
            .map(|(position, value)| (position.to_string(), value))
            .collect(),
        _ => Vec::new(),
    };
    for (name, value) in entries {
        let location = format!("{prefix}/{name}");
        locations(value, &location, found);
        found.push(location);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    /// A spec is refused, or everything that Kiln derives from it is valid.
    #[test]
    fn extreme_values_are_refused_or_harmless(
        changes in prop::collection::vec((any::<prop::sample::Index>(), extreme_value()), 1..3),
        sources in prop::sample::select(vec![&[EVERYTHING][..], &[EVERYTHING, REMAINING]]),
    ) {
        let mut document = document_of(sources);
        for (index, value) in changes {
            let mut found = Vec::new();
            locations(&document, "", &mut found);
            *document.pointer_mut(index.get(&found)).unwrap() = value;
        }
        let Ok(mut spec) = VmSpec::from_value(document) else {
            return Ok(());
        };
        spec.name_devices();
        if let Err(error) = spec.validate() {
            prop_assert!(!error.to_string().is_empty());
            return Ok(());
        }
        let written = serde_json::to_value(&spec).unwrap();
        prop_assert_eq!(&VmSpec::from_value(written).unwrap(), &spec);
        prop_assert!(!spec.kernel_arguments().contains('\0'));
        // Kiln derives the names of files from the names of the VM and of its devices.
        let ids = DeviceKind::ALL.into_iter().flat_map(|kind| kind.ids(&spec));
        let names = spec.name.iter().chain(spec.rate_limits.keys());
        for name in ids.flatten().chain(names.map(String::as_str)) {
            prop_assert!(!name.contains(['/', '\0']) && ![".", ".."].contains(&name));
        }
        prop_assert!((1..=255).contains(&spec.cpu.count) && spec.cpu.count <= spec.cpu.possible());
        prop_assert!(spec.host_resources().are_covered_by(&spec.host_resources()));
        let memory = &spec.memory;
        let grown = memory.size.checked_add(GROWTH);
        if let Some(Ok(resized)) = grown.map(|grown| memory.resized(grown, memory.size)) {
            prop_assert!(Some(resized.size) <= memory.max);
        }
    }
}
