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

/// Each file with the version of the latest published release, and the text before the version.
const PUBLISHED_VERSIONS: [(&str, &str); 3] = [
    ("Formula/kiln.rb", "\n  version \""),
    ("docs/verifying-releases.md", "--source-ref refs/tags/v"),
    (
        "site/source/repository.ts",
        "\nexport const LATEST_RELEASE = \"",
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

/// Returns the version after a text in a file.
fn version_after(file: &str, start: &str) -> String {
    let content = read(file);
    let Some((_, rest)) = content.split_once(start) else {
        panic!("{file} lacks {start:?}");
    };
    let is_part = |letter: &char| letter.is_ascii_digit() || *letter == '.';
    rest.chars().take_while(is_part).collect()
}

#[test]
fn the_files_about_the_published_release_have_the_same_version() {
    let (formula, start) = PUBLISHED_VERSIONS[0];
    let published = version_after(formula, start);
    for (file, start) in PUBLISHED_VERSIONS {
        assert_eq!(version_after(file, start), published, "{file}");
    }
    // The formula downloads the archives of its own version.
    let formula = read(formula);
    let archives = formula.matches("/releases/download/").count();
    let current = format!("/releases/download/v{published}/");
    assert_eq!(formula.matches(&current).count(), archives);
    read(&format!("docs/releases/{published}.md"));
}

#[test]
fn the_version_has_release_notes() {
    let notes = read(&format!("docs/releases/{VERSION}.md"));
    assert!(!notes.contains("<!--"), "the notes still have the comment");
}
