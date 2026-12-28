//! The files in `lab/` that the tasks and the workflows name exist. Most of these paths are used
//! only on another machine, so no other test notices a wrong one.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::fs;
use std::path::{Path, PathBuf};

/// The directories with the files that name paths in `lab/`.
const SOURCES: [&str; 2] = ["crates/xtask/src", ".github"];

/// The description of a private lab host, which Git ignores.
const PRIVATE: &str = "lab/host.json";

/// Returns all files in a directory and its subdirectories.
fn files_in(directory: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(directory).unwrap();
    entries
        .map(|entry| entry.unwrap().path())
        .flat_map(|path| {
            if path.is_dir() {
                files_in(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

/// Returns the paths in a text that begin with `lab/`, relative to the workspace root.
fn lab_paths(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| !character.is_ascii_alphanumeric() && !"/._-".contains(character))
        .map(|word| word.trim_start_matches('/').trim_end_matches('.'))
        .filter(|word| word.starts_with("lab/"))
}

#[test]
fn paths_in_the_lab_directory_exist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut count = 0;
    for file in SOURCES.iter().flat_map(|name| files_in(&root.join(name))) {
        let text = fs::read_to_string(&file).unwrap();
        for path in lab_paths(&text).filter(|&path| path != PRIVATE) {
            assert!(root.join(path).exists(), "{}: {path}", file.display());
            count += 1;
        }
    }
    assert!(count > 0);
}
