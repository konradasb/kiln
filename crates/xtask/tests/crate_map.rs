//! Checks the crate map in `docs/codebase.md` against the dependencies of the crates, so that the
//! layers in the documentation are those of the code.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// The heading of the crates that are not shipped, which have no place in the map.
const TOOLS: &str = "Tools and tests";

/// The map, and the crates of each of its layers.
struct Documented {
    /// The arrows of the map, from the title of a layer to that of another one.
    arrows: BTreeSet<(String, String)>,
    /// The title of the layer of each crate.
    layers: BTreeMap<String, String>,
    /// The crates that the section about tools names.
    tools: BTreeSet<String>,
}

/// Returns the names in backquotes that belong to crates.
fn crates_in(text: &str) -> impl Iterator<Item = String> {
    let names = text.split('`').skip(1).step_by(2);
    names
        .filter(|name| *name == "kiln" || *name == "xtask" || name.starts_with("kiln-"))
        .map(str::to_owned)
}

/// Returns the titles of the nodes of the first flowchart, and its arrows.
fn arrows_of_map(document: &str) -> BTreeSet<(String, String)> {
    let map = document.split("```mermaid\nflowchart TD\n").nth(1).unwrap();
    let map = map.split("```").next().unwrap();
    let titles: BTreeMap<_, _> = map
        .lines()
        .filter_map(|line| {
            let (node, label) = line.trim().split_once("[\"")?;
            Some((node, label.split("<br/>").next()?))
        })
        .collect();
    map.lines()
        .filter_map(|line| line.trim().split_once(" --> "))
        .map(|(from, to)| (titles[from].to_owned(), titles[to].to_owned()))
        .collect()
}

/// Reads the guide. A crate in two layers is an error.
fn documented() -> Documented {
    let document = include_str!("../../../docs/codebase.md");
    let mut layers = BTreeMap::new();
    let mut tools = BTreeSet::new();
    let crates = document.split("\n## Crates\n").nth(1).unwrap();
    for section in crates.split("\n### ").skip(1) {
        let (title, text) = section.split_once('\n').unwrap();
        if title == TOOLS {
            tools.extend(crates_in(text.trim_start().split("\n\n").next().unwrap()));
            continue;
        }
        for row in text.lines().filter(|line| line.starts_with("| [`")) {
            let name = crates_in(row).next().unwrap();
            let former = layers.insert(name.clone(), title.to_owned());
            assert_eq!(former, None, "{name} is in two layers");
        }
    }
    Documented {
        arrows: arrows_of_map(document),
        layers,
        tools,
    }
}

/// Returns the crates of the workspace that each crate needs to run. Dependencies of tests and of
/// build scripts are not included.
fn dependencies() -> BTreeMap<String, BTreeSet<String>> {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version=1", "--no-deps", "--offline"])
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
        .output()
        .unwrap();
    let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
    let packages = metadata["packages"].as_array().unwrap();
    let name_of = |value: &Value| value["name"].as_str().unwrap().to_owned();
    let members: BTreeSet<String> = packages.iter().map(name_of).collect();
    packages
        .iter()
        .map(|package| {
            let needed = package["dependencies"].as_array().unwrap().iter();
            let needed = needed.filter(|dependency| dependency["kind"].is_null());
            let needed = needed.map(name_of).filter(|name| members.contains(name));
            (name_of(package), needed.collect())
        })
        .collect()
}

/// Returns the layers that the arrows reach from a layer, including itself.
fn reachable(arrows: &BTreeSet<(String, String)>, from: &str) -> BTreeSet<String> {
    let mut reached = BTreeSet::from([from.to_owned()]);
    let mut next = vec![from.to_owned()];
    while let Some(layer) = next.pop() {
        for (_, to) in arrows.iter().filter(|(start, _)| *start == layer) {
            if reached.insert(to.clone()) {
                next.push(to.clone());
            }
        }
    }
    reached
}

#[test]
fn every_crate_has_one_place_in_the_guide() {
    let Documented { layers, tools, .. } = documented();
    let listed: BTreeSet<_> = layers.into_keys().chain(tools).collect();
    let existing: BTreeSet<_> = dependencies().into_keys().collect();
    let missing: Vec<_> = existing.difference(&listed).collect();
    let outdated: Vec<_> = listed.difference(&existing).collect();
    assert!(
        missing.is_empty() && outdated.is_empty(),
        "docs/codebase.md lacks {missing:?}, and names {outdated:?}, which do not exist"
    );
}

#[test]
fn dependencies_follow_the_arrows_of_the_map() {
    let Documented { arrows, layers, .. } = documented();
    let mut used = BTreeSet::new();
    for (name, needed) in dependencies() {
        let Some(layer) = layers.get(&name) else {
            continue;
        };
        let allowed = reachable(&arrows, layer);
        for dependency in needed {
            let below = layers.get(&dependency);
            let below = below.unwrap_or_else(|| unreachable!("{name} needs the tool {dependency}"));
            assert!(
                allowed.contains(below),
                "{name} ({layer}) depends on {dependency} ({below}), against the map in \
                 docs/codebase.md"
            );
            used.insert((layer.clone(), below.clone()));
        }
    }
    let unused: Vec<_> = arrows.difference(&used).collect();
    assert!(unused.is_empty(), "no dependency follows {unused:?}");
}

/// Two layers that reach each other would be one.
#[test]
fn the_map_has_no_cycle() {
    let arrows = documented().arrows;
    assert!(!arrows.is_empty());
    for (from, to) in &arrows {
        assert!(
            !reachable(&arrows, to).contains(from),
            "{from} and {to} depend on each other"
        );
    }
}
