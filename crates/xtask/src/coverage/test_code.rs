//! The parts of the source code that exist only in tests.
//!
//! Tests execute nearly all of their own lines, so these would raise the share of executed lines of
//! a crate without any statement about its code.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The start of the attribute of code that is compiled only for tests. Code with `any(test, …)` is
/// also a part of other programs.
const ATTRIBUTES: [&str; 2] = ["#[cfg(test)]", "#[cfg(all(test,"];

/// The test modules of all crates.
#[derive(Debug, Default)]
pub(super) struct TestCode {
    /// The number of the first line of the test module in a source file. Such a module is always
    /// the last item: Clippy has a lint for it.
    first_lines: BTreeMap<PathBuf, usize>,
    /// The paths of the test modules in files of their own, without the extension `.rs`.
    modules: BTreeSet<PathBuf>,
}

impl TestCode {
    /// Finds the test modules in the directory `crates`. Reads all source files: a `lib.rs` often
    /// declares test modules, but has no executable line of its own.
    pub(super) fn find(crates: &Path) -> io::Result<Self> {
        let mut found = Self::default();
        for package in fs::read_dir(crates)? {
            let sources = package?.path().join("src");
            if sources.exists() {
                found.search(&sources)?;
            }
        }
        Ok(found)
    }

    /// Returns the number of the first line after the code of a source file, or `None` if the whole
    /// file belongs to a test module.
    pub(super) fn end_of_code(&self, path: &Path) -> Option<usize> {
        // A test module can have modules of its own, in a directory with its name.
        let module = path.with_extension("");
        if module.ancestors().any(|path| self.modules.contains(path)) {
            return None;
        }
        Some(self.first_lines.get(path).copied().unwrap_or(usize::MAX))
    }

    /// Adds the test modules of all source files in a directory and its subdirectories.
    fn search(&mut self, directory: &Path) -> io::Result<()> {
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            if path.is_dir() {
                self.search(&path)?;
            } else if path.extension() == Some(OsStr::new("rs")) {
                self.add(&path, &fs::read_to_string(&path)?);
            }
        }
        Ok(())
    }

    /// Adds the test modules that the source file `path` with this content declares.
    fn add(&mut self, path: &Path, content: &str) {
        let mut lines = (1..).zip(content.lines());
        while let Some((number, line)) = lines.next() {
            if !ATTRIBUTES.iter().any(|start| line.starts_with(start)) {
                continue;
            }
            // Other attributes, which can have several lines, can follow.
            let is_attribute = |line: &str| line.starts_with(['#', ' ', ')']);
            let item = lines.find(|(_, line)| !is_attribute(line));
            let Some((_, module)) = item.and_then(|(_, item)| item.split_once("mod ")) else {
                continue;
            };
            if let Some(name) = module.strip_suffix(';') {
                self.modules.insert(directory_of_modules(path).join(name));
            } else {
                self.first_lines.insert(path.to_owned(), number);
                break;
            }
        }
    }
}

/// Returns the directory with the modules that a source file declares.
fn directory_of_modules(path: &Path) -> PathBuf {
    let is_root = path.ends_with("lib.rs") || path.ends_with("main.rs");
    if is_root {
        path.with_file_name("")
    } else {
        path.with_extension("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_modules_are_found_in_the_file_and_in_others() {
        let content = "mod disk;\n#[cfg(test)]\npub(crate) mod test_file;\n\
                       #[cfg(test)]\nfn only_a_function() {}\n\
                       #[cfg(any(test, feature = \"driver\"))]\nmod driver;\n\
                       #[cfg(all(test, target_os = \"linux\"))]\n#[expect(\n    lint,\n)]\n\
                       mod tests {\n    use super::*;\n}\n";
        let mut found = TestCode::default();
        found.add(Path::new("src/lib.rs"), content);
        found.add(Path::new("src/disk.rs"), "#[cfg(test)]\nmod tests;\n");
        let end_of_code = |path| found.end_of_code(Path::new(path));
        assert_eq!(end_of_code("src/lib.rs"), Some(8));
        for file in ["src/disk.rs", "src/driver.rs", "src/tests.rs"] {
            assert_eq!(end_of_code(file), Some(usize::MAX), "{file}");
        }
        for file in [
            "src/test_file.rs",
            "src/test_file/image.rs",
            "src/disk/tests.rs",
        ] {
            assert_eq!(end_of_code(file), None, "{file}");
        }
    }
}
