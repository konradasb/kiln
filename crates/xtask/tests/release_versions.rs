//! Checks that all parts of a release have the same version, and that this version has release
//! notes. The release workflow checks this too, but only after all tests with VMs.
#![expect(clippy::panic, reason = "a test fails by panicking")]

use std::fs;
use std::path::Path;

/// The version of the workspace, which the programs and the packages have.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Each file of an SDK with a version of its own, and the text before the version.
const SDK_VERSIONS: [(&str, &str); 4] = [
    (
        "sdk/python/pyproject.toml",
        "\nname = \"kiln-vmm\"\nversion = \"",
    ),
    ("sdk/python/uv.lock", "\nname = \"kiln-vmm\"\nversion = \""),
    (
        "sdk/typescript/package.json",
        "\n  \"name\": \"kiln-vmm\",\n  \"version\": \"",
    ),
    (
        "sdk/typescript/package-lock.json",
        "\n  \"name\": \"kiln-vmm\",\n  \"version\": \"",
    ),
];

/// Returns the content of a file of the repository.
fn read(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(file);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[test]
fn the_sdks_have_the_version_of_the_program() {
    for (file, start) in SDK_VERSIONS {
        let expected = format!("{start}{VERSION}\"");
        assert!(read(file).contains(&expected), "{file} lacks {expected:?}");
    }
}

#[test]
fn the_version_has_release_notes() {
    let notes = read(&format!("docs/releases/{VERSION}.md"));
    assert!(!notes.contains("<!--"), "the notes still have the comment");
}
