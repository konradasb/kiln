//! Checks that the documentation shows the systemd units and the script of the package `kiln`
//! without differences, because operators without the package copy them from there.
#![expect(clippy::panic, reason = "a test fails by panicking")]

use std::fs;
use std::path::Path;

/// Each file in `release/packages`, and the document with its content.
const FILES: [(&str, &str); 4] = [
    ("kiln@.service", "docs/operations.md"),
    ("kiln-metrics", "docs/metrics.md"),
    ("kiln-metrics.service", "docs/metrics.md"),
    ("kiln-metrics.timer", "docs/metrics.md"),
];

/// Returns the content of a file of the repository.
fn read(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(file);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[test]
fn the_documentation_contains_the_packaged_files() {
    let package = read("release/packages/kiln.yaml");
    for (file, document) in FILES {
        let source = format!("${{HERE}}/packages/{file}\"");
        assert!(package.contains(&source), "the package lacks {file}");
        let content = read(&format!("release/packages/{file}"));
        let block = format!("\n{content}```\n");
        let is_shown = read(document).contains(&block);
        assert!(is_shown, "{document} has another version of {file}");
    }
}
