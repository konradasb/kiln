//! Comparison of the types of the saved state with a record for each format.
//!
//! The types belong to many crates, and a change of one is a change of the format. Stored snapshots
//! show only errors in the state of their own devices. This test therefore reads the definitions of
//! all types, for both architectures. The records of two formats also prove that the step between
//! them has nothing to convert.
//!
//! **After a change of a type:** if a release has written the newest format, increment
//! [`NEWEST`] and add a step as described in [`format`](super). Then record the types with
//! `KILN_RECORD_STATE_TYPES=1 cargo test -p kiln-snapshot state_types`. Never change the record of
//! a format that a release has written.
//!
//! The VM spec is not part of the records, because the checks of the stable interfaces compare it
//! with each release.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::{env, fs};

use super::{NEWEST, STEPS, Step};

/// Embeds source files, because the tests also run on hosts without the repository. The result
/// contains the path of each file below `crates`, and its content.
macro_rules! sources {
    ($($path:literal),* $(,)?) => {
        &[$(($path, include_str!(concat!("../../../", $path)))),*]
    };
}

/// The files that define the types of the state.
const SOURCES: &[(&str, &str)] = sources![
    "kiln-devices/src/clock.rs",
    "kiln-devices/src/prime_cell/power_button.rs",
    "kiln-devices/src/processor_controller.rs",
    "kiln-devices/src/serial.rs",
    "kiln-devices/src/slot_controller.rs",
    "kiln-file-server/src/saved.rs",
    "kiln-hypervisor/src/aarch64/clocks.rs",
    "kiln-hypervisor/src/aarch64/interrupt_controller_state.rs",
    "kiln-hypervisor/src/aarch64/vcpu_state.rs",
    "kiln-hypervisor/src/x86_64/clocks.rs",
    "kiln-hypervisor/src/x86_64/pending_events.rs",
    "kiln-hypervisor/src/x86_64/registers.rs",
    "kiln-hypervisor/src/x86_64/vcpu_state.rs",
    "kiln-interrupts/src/io_apic.rs",
    "kiln-interrupts/src/io_apic/redirection.rs",
    "kiln-packet-filter/src/lookups.rs",
    "kiln-pci/src/msix.rs",
    "kiln-snapshot/src/checksum.rs",
    "kiln-snapshot/src/description.rs",
    "kiln-snapshot/src/disk.rs",
    "kiln-snapshot/src/state_file.rs",
    "kiln-snapshot/src/working_set.rs",
    "kiln-units/src/guest_address.rs",
    "kiln-virtio/src/driver_signal.rs",
    "kiln-virtio/src/front_end.rs",
    "kiln-virtio/src/front_end/registers.rs",
    "kiln-virtio/src/layout.rs",
    "kiln-virtio/src/pci_transport.rs",
    "kiln-vmm/src/machine/aarch64/clocks.rs",
    "kiln-vmm/src/machine/aarch64/platform_devices.rs",
    "kiln-vmm/src/machine/aarch64/processors.rs",
    "kiln-vmm/src/machine/disk_identity.rs",
    "kiln-vmm/src/machine/large_bar_window.rs",
    "kiln-vmm/src/machine/memory_layout.rs",
    "kiln-vmm/src/machine/state.rs",
    "kiln-vmm/src/machine/x86_64/clocks.rs",
    "kiln-vmm/src/machine/x86_64/platform_devices.rs",
    "kiln-vmm/src/machine/x86_64/processors.rs",
];

/// The records of the formats before the newest one, from the oldest to the newest. The types of
/// formats 1 and 2 were not recorded.
const EARLIER: &[(u32, &str)] = &[(3, include_str!("state_types/format-3.txt"))];

/// The record of the newest format.
const CURRENT: &str = include_str!("state_types/format-4.txt");

/// Types that are defined elsewhere: those of the standard library, the VM spec, and types whose
/// text form has tests of its own.
const OTHER_TYPES: &[&str] = &[
    "BTreeMap",
    "ByteSize",
    "HexBytes",
    "Ipv4Addr",
    "Option",
    "PathBuf",
    "Range",
    "RegisterId",
    "String",
    "Vec",
    "VecDeque",
    "VmSpec",
];

/// A type.
#[derive(Debug, Default, Eq, PartialEq)]
struct Definition {
    /// Attributes of the complete type that determine its serialized form.
    attributes: String,
    /// The type of each field, or the content of each variant, by name.
    parts: BTreeMap<String, Part>,
}

/// A field or variant.
#[derive(Debug, Eq, PartialEq)]
struct Part {
    /// The definition without the name.
    text: String,
    /// Whether the state can lack the field.
    has_default: bool,
}

/// The types, by the name with its crate and architecture.
type Definitions = BTreeMap<String, Definition>;

/// Returns the types in the sources.
fn current_definitions() -> Definitions {
    let mut definitions = Definitions::new();
    for (path, source) in SOURCES {
        let (owner, _) = path.split_once('/').unwrap();
        let architecture = ["x86_64", "aarch64"];
        let architecture = architecture.iter().find(|name| path.contains(*name));
        let owner = architecture.map_or(owner.to_owned(), |name| format!("{owner} {name}"));
        let found = definitions_in(source);
        assert!(!found.is_empty(), "no serialized type in {path}");
        for (name, definition) in found {
            let earlier = definitions.insert(format!("{owner} {name}"), definition);
            assert_eq!(earlier, None, "two types have the name `{owner} {name}`");
        }
    }
    definitions
}

/// Returns the serialized types of a file, by name. The text has the format of `rustfmt`: a type
/// starts at the first column, and ends at the next brace there.
fn definitions_in(source: &str) -> Vec<(String, Definition)> {
    let lines = source.lines().map(str::trim_end);
    let mut lines = lines.filter(|line| !line.trim_start().starts_with("//"));
    let mut definitions = Vec::new();
    let mut attributes = String::new();
    while let Some(line) = lines.next() {
        if line.starts_with("#[") {
            attributes += line;
            while !attributes.ends_with(']') {
                attributes += lines.next().unwrap().trim_start();
            }
            continue;
        }
        let attributes = std::mem::take(&mut attributes);
        let Some(name) = name_of_type(line).filter(|_| attributes.contains("Deserialize")) else {
            continue;
        };
        let mut definition = Definition {
            attributes: serialized_form(&attributes),
            parts: BTreeMap::new(),
        };
        if line.ends_with('{') {
            let body: Vec<_> = lines.by_ref().take_while(|line| *line != "}").collect();
            definition.parts = parts_of(&body, definition.attributes.contains("default"));
        } else {
            let content = line.split_once(name).unwrap().1.trim_end_matches(';');
            let content = content.replace("pub(crate) ", "").replace("pub ", "");
            definition
                .parts
                .insert("0".to_owned(), part(&content, false));
        }
        definitions.push((name.to_owned(), definition));
    }
    definitions
}

/// Returns the name of the type that this line starts to define.
fn name_of_type(line: &str) -> Option<&str> {
    let line = without_visibility(line);
    let line = line
        .strip_prefix("struct ")
        .or(line.strip_prefix("enum "))?;
    line.split(|character: char| !character.is_alphanumeric())
        .next()
}

/// Removes `pub` or `pub(…)`.
fn without_visibility(text: &str) -> &str {
    let Some(text) = text.strip_prefix("pub") else {
        return text;
    };
    let scope = text
        .strip_prefix('(')
        .and_then(|scope| scope.split_once(')'));
    scope.map_or(text, |(_, text)| text).trim_start()
}

/// Returns the fields or variants in the body of a type.
fn parts_of(body: &[&str], has_default: bool) -> BTreeMap<String, Part> {
    let mut parts = BTreeMap::new();
    let mut attributes = String::new();
    let mut text = String::new();
    for line in body {
        let line = line.trim_start();
        let is_complete = |text: &str| {
            let count = |characters: [char; 3]| text.matches(characters).count();
            count(['(', '[', '{']) == count([')', ']', '}'])
        };
        if text.is_empty() && (line.starts_with("#[") || !is_complete(&attributes)) {
            attributes += line;
            continue;
        }
        text += line;
        if !is_complete(&text) || !text.ends_with(',') {
            continue;
        }
        let definition = std::mem::take(&mut text);
        let definition = without_visibility(definition.trim_end_matches(','));
        let end =
            definition.find(|character: char| !character.is_alphanumeric() && character != '_');
        let (name, content) = definition.split_at(end.unwrap_or(definition.len()));
        let form = serialized_form(&std::mem::take(&mut attributes));
        let has_default = has_default || form.contains("default");
        let content = content.trim_start_matches(": ");
        let form = form.replace("default", "");
        let separator = if form.is_empty() { "" } else { " " };
        let text = format!("{content}{separator}{form}");
        parts.insert(name.to_owned(), part(&text, has_default));
    }
    assert!(text.is_empty() && attributes.is_empty(), "{text}");
    parts
}

/// Returns a field or variant.
fn part(text: &str, has_default: bool) -> Part {
    Part {
        text: text.to_owned(),
        has_default,
    }
}

/// Returns the attributes that determine the serialized form. The others only omit a default value,
/// or limit the size.
fn serialized_form(attributes: &str) -> String {
    let attributes = attributes.split("#[").filter_map(|attribute| {
        let attribute = attribute.strip_prefix("serde(")?;
        attribute.trim_end().strip_suffix(")]")
    });
    let arguments = attributes.flat_map(|attribute| attribute.split(','));
    let arguments = arguments.map(str::trim).filter(|argument| {
        let others = ["skip_serializing_if", "deserialize_with"];
        !argument.is_empty() && !others.iter().any(|other| argument.starts_with(other))
    });
    arguments.collect::<Vec<_>>().join(", ")
}

/// Returns the text of a record.
fn record_of(definitions: &Definitions) -> String {
    let mut record = String::new();
    for (name, definition) in definitions {
        writeln!(record, "{name} [{}]", definition.attributes).unwrap();
        for (name, part) in &definition.parts {
            let default = if part.has_default { " = default" } else { "" };
            writeln!(record, "  {name}: {}{default}", part.text).unwrap();
        }
    }
    record
}

/// Reads a record.
fn definitions_of(record: &str) -> Definitions {
    let mut definitions: Vec<(String, Definition)> = Vec::new();
    for line in record.lines() {
        if let Some(line) = line.strip_prefix("  ") {
            let (name, text) = line.split_once(": ").unwrap();
            let shortened = text.strip_suffix(" = default");
            let part = part(shortened.unwrap_or(text), shortened.is_some());
            let (_, definition) = definitions.last_mut().unwrap();
            definition.parts.insert(name.to_owned(), part);
        } else {
            let (name, attributes) = line.split_once(" [").unwrap();
            let definition = Definition {
                attributes: attributes.trim_end_matches(']').to_owned(),
                parts: BTreeMap::new(),
            };
            definitions.push((name.to_owned(), definition));
        }
    }
    definitions.into_iter().collect()
}

/// Returns why a state with the types `earlier` may not be one with the types `later`.
fn incompatibilities(earlier: &Definitions, later: &Definitions) -> Vec<String> {
    let mut found = Vec::new();
    for (name, old) in earlier {
        let Some(new) = later.get(name) else {
            found.push(format!("`{name}` is missing"));
            continue;
        };
        if old.attributes != new.attributes {
            found.push(format!("the attributes of `{name}` differ"));
        }
        for (field, old) in &old.parts {
            match new.parts.get(field) {
                Some(new) if new.text == old.text && (new.has_default || !old.has_default) => {}
                _ => found.push(format!("`{field}` of `{name}` is missing or differs")),
            }
        }
        // A new variant starts with an upper-case letter, and no earlier state has it.
        let added = new.parts.iter().filter(|(field, part)| {
            let is_variant = field.starts_with(|first: char| first.is_ascii_uppercase());
            !old.parts.contains_key(*field) && !part.has_default && !is_variant
        });
        found.extend(added.map(|(field, _)| format!("`{field}` of `{name}` has no default")));
    }
    found
}

#[test]
fn the_types_of_the_state_match_the_format() {
    let definitions = current_definitions();
    let record = record_of(&definitions);
    assert_eq!(definitions_of(&record), definitions);
    if env::var_os("KILN_RECORD_STATE_TYPES").is_some() {
        let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/src/format/state_types");
        fs::write(format!("{directory}/format-{NEWEST}.txt"), record).unwrap();
        return;
    }
    let recorded = definitions_of(CURRENT);
    let names: BTreeSet<_> = definitions.keys().chain(recorded.keys()).collect();
    let changed = names.into_iter();
    let changed: Vec<_> = changed
        .filter(|name| definitions.get(*name) != recorded.get(*name))
        .collect();
    assert!(
        changed.is_empty(),
        "the serialized form of {changed:?} differs from that of format {NEWEST}: see the \
         description of the module `state_types`"
    );
}

#[test]
fn all_types_of_the_state_are_recorded() {
    let definitions = current_definitions();
    let known = definitions.keys();
    let known = known.filter_map(|name| name.split(' ').next_back());
    let known: BTreeSet<_> = known.chain(OTHER_TYPES.iter().copied()).collect();
    for (name, definition) in &definitions {
        for (field, part) in &definition.parts {
            // Attributes contain names of functions and formats, and no types.
            let words = part
                .text
                .split(|character: char| !character.is_alphanumeric());
            let mut types =
                words.filter(|word| word.starts_with(|first: char| first.is_uppercase()));
            let unknown = types.find(|word| !known.contains(word));
            assert_eq!(
                unknown, None,
                "the type of `{field}` in `{name}` is not recorded"
            );
        }
    }
}

#[test]
fn a_step_without_a_conversion_reads_all_earlier_states() {
    let mut later = definitions_of(CURRENT);
    for (format, record) in EARLIER.iter().rev() {
        let earlier = definitions_of(record);
        let step = STEPS[usize::try_from(format - super::OLDEST).unwrap()];
        if matches!(step, Step::Unchanged) {
            let found = incompatibilities(&earlier, &later);
            assert!(
                found.is_empty(),
                "format {format} needs a conversion: {found:#?}"
            );
        }
        later = earlier;
    }
}

#[test]
fn an_incompatible_change_is_found() {
    let source = |body: &str| {
        let text = format!("#[derive(Deserialize)]\npub struct State {{\n{body}\n}}\n");
        definitions_in(&text).into_iter().collect::<Definitions>()
    };
    let earlier = source("    pub(super) first: u8,\n    second: Option<u8>,");
    let changes = |body: &str| incompatibilities(&earlier, &source(body)).len();
    let same = "    first: u8,\n    second: Option<u8>,";
    assert_eq!(changes(same), 0);
    assert_eq!(changes("    first: u8,"), 1);
    assert_eq!(changes("    first: u16,\n    second: Option<u8>,"), 1);
    assert_eq!(changes(&format!("{same}\n    third: u8,")), 1);
    let optional =
        "#[serde(\n        default,\n        skip_serializing_if = \"is_default\"\n    )]";
    assert_eq!(
        changes(&format!("{same}\n    {optional}\n    third: u8,")),
        0
    );
    assert_eq!(
        changes(&format!(
            "{same}\n    #[serde(rename = \"3\")]\n    third: u8,"
        )),
        1
    );
}
