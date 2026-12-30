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
        let path = unused_path_in(parent, name);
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
    let path = unused_path("file");
    let mut options = File::options();
    let options = options.read(true).write(true).create_new(true);
    let mut file = options.open(&path).unwrap();
    fs::remove_file(path).unwrap();
    file.write_all(content).unwrap();
    file
}

/// Returns a path in the temporary directory that no other test uses, for example for a socket. It
/// contains `name`. The test removes the file that it creates there.
#[must_use]
pub fn unused_path(name: &str) -> PathBuf {
    unused_path_in(&env::temp_dir(), name)
}

/// Returns a path in `parent` that no other test uses.
fn unused_path_in(parent: &Path, name: &str) -> PathBuf {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    loop {
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!("kiln-{name}-{}-{number}", process::id()));
        // A killed process with the same ID may have left its files.
        if path.symlink_metadata().is_err() {
            return path;
        }
    }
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
    fn the_file_of_an_earlier_process_is_not_used() {
        let directory = TestDirectory::new("left");
        let next = |path: &Path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            let (start, number) = name.rsplit_once('-').unwrap();
            let number: u32 = number.parse().unwrap();
            // The tests of this crate run in parallel, and take fewer numbers than this.
            (1..100)
                .map(move |step| format!("{start}-{}", number + step))
                .collect::<Vec<_>>()
        };
        let left = next(&unused_path_in(&directory, "same"));
        for name in &left {
            fs::write(directory.join(name), "").unwrap();
        }
        let path = unused_path_in(&directory, "same");
        assert!(!path.exists());
        assert!(!left.iter().any(|name| path.ends_with(name)));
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
