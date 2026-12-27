//! Checks that every crate has a README whose first paragraph begins with the description in its
//! `Cargo.toml`, so that the two do not drift apart.

use std::fs;
use std::path::Path;

#[test]
fn every_crate_has_a_readme_that_begins_with_its_description() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for entry in fs::read_dir(crates).unwrap() {
        let directory = entry.unwrap().path();
        let Ok(manifest) = fs::read_to_string(directory.join("Cargo.toml")) else {
            continue;
        };
        let name = directory.file_name().unwrap().display();
        let description = manifest
            .lines()
            .find_map(|line| line.strip_prefix("description = \"")?.strip_suffix('"'))
            .unwrap_or_else(|| unreachable!("{name} has no description"));
        let readme = fs::read_to_string(directory.join("README.md"))
            .unwrap_or_else(|error| unreachable!("the README of {name}: {error}"));
        let first_paragraph = readme.split("\n\n").nth(1).unwrap_or_default();
        let first_paragraph = first_paragraph.replace('\n', " ").replace('`', "");
        assert!(
            first_paragraph.starts_with(description),
            "the README of {name} does not begin with \"{description}\""
        );
    }
}
