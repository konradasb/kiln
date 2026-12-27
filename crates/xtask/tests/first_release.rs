//! Checks that no text mentions a version of Kiln before 1.0.0, which is the first release.

use std::fs;
use std::path::Path;
use std::process::Command;

/// The types of files with texts for users and contributors.
const TYPES: [&str; 7] = ["*.md", "*.rs", "*.go", "*.py", "*.ts", "*.sh", "*.yaml"];

/// The words before the number of a version of Kiln, in lower case. Other projects, such as Rust
/// crates, have versions that start with a zero too, but the texts name them differently.
const PHRASES: [&str; 6] = [
    "kiln 0.",
    "kiln v0.",
    "releases/tag/v0.",
    "releases/download/v0.",
    "since release 0.",
    "since version 0.",
];

/// Returns whether a line in lower case mentions a version. A duration such as `Kiln 0.22 s` has a
/// unit.
fn mentions_a_version(line: &str) -> bool {
    PHRASES.iter().any(|phrase| {
        line.split(phrase).skip(1).any(|rest| {
            let after = rest.trim_start_matches(|letter: char| letter.is_ascii_digit());
            after != rest
                && ![" s", " ms", " µs"]
                    .iter()
                    .any(|unit| after.starts_with(unit))
        })
    })
}

#[test]
fn no_text_mentions_an_earlier_version() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let listed = Command::new("git")
        .args(["ls-files", "--"])
        .args(TYPES)
        .current_dir(&root)
        .output()
        .unwrap();
    let files = String::from_utf8(listed.stdout).unwrap();
    let mut mentions = Vec::new();
    // This file contains the phrases itself.
    for file in files.lines().filter(|file| !file.ends_with(file!())) {
        let Ok(text) = fs::read_to_string(root.join(file)) else {
            continue;
        };
        for (number, line) in (1..).zip(text.lines()) {
            let line = line.to_lowercase();
            if mentions_a_version(&line) {
                mentions.push(format!("{file}:{number}: {line}"));
            }
        }
    }
    assert!(
        files.lines().count() > 100,
        "the list of files is incomplete"
    );
    assert_eq!(mentions, [""; 0]);
}
