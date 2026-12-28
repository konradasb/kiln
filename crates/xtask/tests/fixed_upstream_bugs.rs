//! Checks the document that names a Kiln test for each bug fixed in Firecracker and Cloud
//! Hypervisor. Renaming or removing such a test must not leave a stale name behind.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// The document, from the root of the repository.
const DOCUMENT: &str = "docs/research/fixed-upstream-bugs.md";

/// Adds the names of all functions in a directory of Rust code.
fn collect_functions(directory: &Path, functions: &mut BTreeSet<String>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_functions(&path, functions);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let code = fs::read_to_string(&path).unwrap();
            let names = code.split("fn ").skip(1).filter_map(|rest| {
                let is_part = |letter: char| letter.is_ascii_alphanumeric() || letter == '_';
                rest.split(|letter| !is_part(letter)).next()
            });
            functions.extend(names.map(str::to_owned));
        }
    }
}

/// Returns the names of functions in the last column of each table.
fn named_functions(document: &str) -> BTreeSet<&str> {
    let rows = document.lines().filter_map(|line| line.strip_suffix(" |"));
    let last_columns = rows.filter_map(|row| row.rsplit(" | ").next());
    let code = last_columns.flat_map(|text| text.split('`').skip(1).step_by(2));
    let is_function = |name: &&str| {
        let is_part =
            |letter: char| letter.is_ascii_lowercase() || letter.is_ascii_digit() || letter == '_';
        name.contains('_') && name.chars().all(is_part)
    };
    code.filter(is_function).collect()
}

#[test]
fn every_named_test_exists() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let document = fs::read_to_string(root.join(DOCUMENT)).unwrap();
    let mut functions = BTreeSet::new();
    collect_functions(&root.join("crates"), &mut functions);
    let named = named_functions(&document);
    assert!(named.len() > 100, "only {} tests are named", named.len());
    let mut missing = named.iter().filter(|name| !functions.contains(**name));
    assert_eq!(missing.next(), None);
}

#[test]
fn names_with_digits_are_checked() {
    let row = "| A bug | `a_4_gib_guest_boots`, `kiln-block`, `0x_FF` |";
    assert_eq!(
        named_functions(row),
        BTreeSet::from(["a_4_gib_guest_boots"])
    );
}
