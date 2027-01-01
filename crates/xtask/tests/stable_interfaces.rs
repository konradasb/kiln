//! Checks that the stable interfaces still contain everything that a release had.
//!
//! `docs/versions-and-support.md` promises that they change only in a compatible way within a major
//! version. The directory `released_interfaces` contains the interfaces of each release, without
//! their descriptions. They are read from the generated documentation of the API and the commands,
//! and from the lists of error codes and metrics, which other tests compare with the code.
//!
//! When a release is prepared, `KILN_RECORD_INTERFACES=1 cargo test -p xtask --test
//! stable_interfaces` adds the file of the version in `Cargo.toml`.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::{env, fs};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The directory with a file for each release.
const RELEASES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/released_interfaces");

/// The stable interfaces of a version.
#[derive(Deserialize, Serialize)]
struct Interfaces {
    /// The flags of each command.
    commands: BTreeMap<String, BTreeSet<String>>,
    /// The error codes.
    error_codes: BTreeSet<String>,
    /// The names of the metrics.
    metrics: BTreeSet<String>,
    /// The `OpenAPI` document, which includes the VM spec.
    api: Value,
}

impl Interfaces {
    /// Reads the current interfaces.
    fn current() -> Self {
        let commands = include_str!("../../../docs/commands.md");
        let error_codes = include_str!("../../../docs/errors.md");
        let metrics = include_str!("../../../docs/metrics.md");
        let api = include_str!("../../../docs/openapi.json");
        let mut api = serde_json::from_str(api).unwrap();
        remove_descriptions(&mut api);
        Self {
            commands: flags_of_commands(commands),
            error_codes: words_with_prefix(error_codes, "KILN-E"),
            metrics: words_with_prefix(metrics, "kiln_"),
            api,
        }
    }

    /// Returns everything in `self` that a client of `earlier` would miss.
    fn incompatibilities(&self, earlier: &Self) -> Vec<String> {
        let mut found = Vec::new();
        for (command, flags) in &earlier.commands {
            match self.commands.get(command) {
                Some(current) => {
                    let missing = flags.difference(current);
                    found.extend(missing.map(|flag| format!("no flag {flag} of `{command}`")));
                }
                None => found.push(format!("no command `{command}`")),
            }
        }
        let codes = earlier.error_codes.difference(&self.error_codes);
        found.extend(codes.map(|code| format!("no error code {code}")));
        let metrics = earlier.metrics.difference(&self.metrics);
        found.extend(metrics.map(|metric| format!("no metric {metric}")));
        compare(&earlier.api, &self.api, "", &mut found);
        found
    }
}

/// Removes the texts for readers, which can change in every release.
fn remove_descriptions(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            // A property can also have the name `description`. Its value is a schema.
            fields.retain(|name, field| {
                !(matches!(&**name, "description" | "summary") && field.is_string())
            });
            fields.values_mut().for_each(remove_descriptions);
        }
        Value::Array(items) => items.iter_mut().for_each(remove_descriptions),
        _ => {}
    }
}

/// Returns the flags of each command, from the tables in its section.
fn flags_of_commands(document: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut commands = BTreeMap::new();
    let mut flags = &mut BTreeSet::new();
    for line in document.lines() {
        if line.starts_with('#') {
            let title = line.trim_start_matches('#').trim().trim_matches('`');
            if title == "kiln" || title.starts_with("kiln ") {
                flags = commands.entry(title.to_owned()).or_default();
            }
        } else if let Some(cell) = line.strip_prefix('|').and_then(|row| row.split('|').next()) {
            let words = cell.split(|character: char| !is_part_of_flag(character));
            let names = words.filter(|word| word.trim_start_matches('-').len() < word.len());
            let names = names.filter(|word| word.ends_with(char::is_alphanumeric));
            flags.extend(names.map(str::to_owned));
        }
    }
    commands
}

/// Returns whether a flag can contain this character.
fn is_part_of_flag(character: char) -> bool {
    character == '-' || character.is_ascii_alphanumeric()
}

/// Returns all words of a text that start with a prefix.
fn words_with_prefix(text: &str, prefix: &str) -> BTreeSet<String> {
    let words = text.split(|character: char| character != '_' && !is_part_of_flag(character));
    let words = words.filter(|word| word.len() > prefix.len() && word.starts_with(prefix));
    words.map(str::to_owned).collect()
}

/// Compares a part of two `OpenAPI` documents, and adds the differences that break a client of the
/// earlier one.
fn compare(earlier: &Value, current: &Value, path: &str, found: &mut Vec<String>) {
    match (earlier, current) {
        (Value::Object(earlier), Value::Object(current)) => {
            for (name, field) in earlier {
                let path = format!("{path}/{name}");
                match current.get(name) {
                    // The version of the API increases with each addition.
                    _ if path == "/info/version" => {}
                    Some(other) => compare(field, other, &path, found),
                    None => found.push(format!("no {path} in the API")),
                }
            }
            // Only the documents that Kiln receives exclude further properties.
            if earlier.get("additionalProperties") == Some(&Value::Bool(false)) {
                expect_no_requirement(earlier, current, path, found);
            }
        }
        (Value::Array(earlier), Value::Array(current)) => {
            for item in earlier {
                let is_kept = current.iter().any(|other| {
                    let mut differences = Vec::new();
                    compare(item, other, path, &mut differences);
                    differences.is_empty()
                });
                if !is_kept {
                    found.push(format!("no {item} in {path} of the API"));
                }
            }
        }
        _ if earlier == current => {}
        _ => found.push(format!(
            "{current} instead of {earlier} in {path} of the API"
        )),
    }
}

/// Checks that a document which was valid has all properties that are now required.
fn expect_no_requirement(
    earlier: &serde_json::Map<String, Value>,
    current: &serde_json::Map<String, Value>,
    path: &str,
    found: &mut Vec<String>,
) {
    let required = |schema: &serde_json::Map<String, Value>| {
        let names = schema.get("required").and_then(Value::as_array).cloned();
        names.unwrap_or_default()
    };
    let before = required(earlier);
    for name in required(current) {
        if !before.contains(&name) {
            found.push(format!("{name} is now required in {path} of the API"));
        }
    }
}

#[test]
fn the_interfaces_contain_those_of_all_releases() {
    let current = Interfaces::current();
    assert!(current.commands.len() > 50 && current.commands["kiln run"].contains("--detach"));
    assert!(current.error_codes.len() > 100 && current.metrics.len() > 30);
    if env::var_os("KILN_RECORD_INTERFACES").is_some() {
        let path = Path::new(RELEASES).join(concat!(env!("CARGO_PKG_VERSION"), ".json"));
        let content = serde_json::to_string_pretty(&current).unwrap();
        fs::write(path, content + "\n").unwrap();
        return;
    }
    let major = env!("CARGO_PKG_VERSION_MAJOR");
    let mut count = 0;
    for release in fs::read_dir(RELEASES).unwrap() {
        let path = release.unwrap().path();
        let version = path.file_stem().unwrap().to_str().unwrap();
        if version.split('.').next() != Some(major) {
            continue;
        }
        let released = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let found = current.incompatibilities(&released);
        assert!(found.is_empty(), "since {version}: {found:#?}");
        count += 1;
    }
    assert_ne!(count, 0, "no interfaces of a release");
}

/// Returns the schemas of the API.
fn schemas(interfaces: &mut Interfaces) -> &mut Value {
    &mut interfaces.api["components"]["schemas"]
}

#[test]
fn incompatible_changes_are_found() {
    let found_after = |change: fn(&mut Interfaces)| {
        let mut changed = Interfaces::current();
        change(&mut changed);
        changed.incompatibilities(&Interfaces::current())
    };
    assert_eq!(found_after(|_| ()), [""; 0]);
    let additions = found_after(|interfaces| {
        interfaces
            .commands
            .entry("kiln new".to_owned())
            .or_default();
        interfaces.error_codes.insert("KILN-E9999".to_owned());
        schemas(interfaces)["DiskSpec"]["properties"]["new"] = Value::Null;
    });
    assert!(additions.is_empty(), "{additions:?}");

    let removals: [fn(&mut Interfaces); 7] = [
        |interfaces| drop(interfaces.commands.remove("kiln run")),
        |interfaces| {
            interfaces
                .commands
                .get_mut("kiln run")
                .unwrap()
                .remove("--detach");
        },
        |interfaces| drop(interfaces.error_codes.pop_first()),
        |interfaces| drop(interfaces.metrics.pop_first()),
        |interfaces| {
            let properties = &mut schemas(interfaces)["DiskSpec"]["properties"];
            properties.as_object_mut().unwrap().remove("queues");
        },
        |interfaces| {
            let required = &mut schemas(interfaces)["DiskSpec"]["required"];
            required.as_array_mut().unwrap().push("queues".into());
        },
        |interfaces| {
            schemas(interfaces)["DiskSpec"]["properties"]["path"]["type"] = "integer".into();
        },
    ];
    for removal in removals {
        assert_eq!(found_after(removal).len(), 1);
    }
}
