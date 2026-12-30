//! Temporary files and directories for tests.
//!
//! Tests run in parallel, in several threads and processes, so each of them needs its own names.
//! The files must also disappear after a failed test. This crate solves both for all other crates.
#![forbid(unsafe_code)]
#![expect(
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

use std::fs::File;
use std::io::Write;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::{env, fs, process};

/// The path of a directory for one test. The directory is removed with its content on drop.
#[derive(Debug)]
pub struct TestDirectory(PathBuf);

impl TestDirectory {
    /// Creates an empty directory. Its path contains `name`, which should be short if the test
    /// creates sockets in the directory.
    #[must_use]
    pub fn new(name: &str) -> Self {
        Self::new_in(&env::temp_dir(), name)
    }

    /// Creates an empty directory in `parent`, for a test that needs a certain file system.
    #[must_use]
    pub fn new_in(parent: &Path, name: &str) -> Self {
        let path = parent.join(unused_name(name));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Deref for TestDirectory {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TestDirectory {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        // The test may have removed the directory itself. A panic here would also hide the failure
        // of the test.
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Returns an open file with this content and without a path. The position is at the end of the
/// content.
#[must_use]
pub fn unlinked_file(content: &[u8]) -> File {
    let path = env::temp_dir().join(unused_name("file"));
    let mut options = File::options();
    let options = options.read(true).write(true).create_new(true);
    let mut file = options.open(&path).unwrap();
    fs::remove_file(path).unwrap();
    file.write_all(content).unwrap();
    file
}

/// Returns a name that no other test uses.
fn unused_name(name: &str) -> String {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    format!("kiln-{name}-{}-{number}", process::id())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Seek};
    use std::panic;

    use super::*;

    #[test]
    fn a_directory_is_removed_after_a_failed_test() {
        let first = TestDirectory::new("same");
        let second = TestDirectory::new("same");
        assert_ne!(*first, *second);
        fs::write(second.join("file"), "content").unwrap();
        let path = second.to_path_buf();
        let failure = panic::catch_unwind(move || {
            let _directory = second;
            panic::resume_unwind(Box::new("failed"));
        });
        failure.unwrap_err();
        assert!(!path.exists());
        assert!(first.is_dir());
    }

    #[test]
    fn an_unlinked_file_has_its_content() {
        let mut file = unlinked_file(b"content");
        file.rewind().unwrap();
        let mut content = String::new();
        file.read_to_string(&mut content).unwrap();
        assert_eq!(content, "content");
    }
}
