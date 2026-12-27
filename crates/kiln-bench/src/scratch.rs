//! Directories for the files of a run.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{fs, io, process};

use thiserror::Error;

/// The error of the creation of a directory.
#[derive(Debug, Error)]
#[error("cannot create {}: {source}", path.display())]
pub(crate) struct ScratchError {
    /// The directory.
    path: PathBuf,
    /// The cause.
    source: io::Error,
}

/// A directory for the files of a run, which is removed on drop.
#[derive(Debug)]
pub(crate) struct ScratchDirectory {
    /// The path.
    path: PathBuf,
}

impl ScratchDirectory {
    /// Creates an empty directory in `parent`.
    pub(crate) fn create(parent: &Path) -> Result<Self, ScratchError> {
        static CREATED: AtomicU64 = AtomicU64::new(0);
        let number = CREATED.fetch_add(1, Ordering::Relaxed);
        create(parent.join(format!("scratch-{}-{number}", process::id()))).map(|path| Self { path })
    }

    /// Returns the path.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Creates an empty subdirectory.
    pub(crate) fn create_subdirectory(&self, name: &str) -> Result<PathBuf, ScratchError> {
        create(self.path.join(name))
    }
}

impl Drop for ScratchDirectory {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.path) {
            eprintln!("cannot remove {}: {error}", self.path.display());
        }
    }
}

/// Creates a directory that must not exist yet.
fn create(path: PathBuf) -> Result<PathBuf, ScratchError> {
    match fs::create_dir(&path) {
        Ok(()) => Ok(path),
        Err(source) => Err(ScratchError { path, source }),
    }
}
