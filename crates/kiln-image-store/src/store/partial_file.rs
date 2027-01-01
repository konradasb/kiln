//! Files that are being written.
//!
//! A command that is killed cannot remove its file. The file is therefore locked for as long as the
//! command or its confined process exists, and the next import removes files without a lock.

use std::fs::{self, File, TryLockError};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process;

use super::disk_lock::open_for_lock;
use crate::error::StoreError;

/// The start of the names.
const PREFIX: &str = "partial-";

/// A file for a new disk. It is removed on drop, unless it was renamed.
#[derive(Debug)]
pub(super) struct PartialFile {
    /// The file.
    pub(super) file: File,
    /// The path.
    pub(super) path: PathBuf,
    /// Whether the file still has this path.
    is_at_path: bool,
}

impl PartialFile {
    /// Creates a file. The caller has locked the store, so no other command regards the file as
    /// abandoned before it is locked.
    pub(super) fn create(directory: &Path) -> Result<Self, StoreError> {
        // Two containers can share the store and have processes with the same ID.
        let names = (0_u32..).map(|number| format!("{PREFIX}{}-{number}", process::id()));
        for path in names.map(|name| directory.join(name)) {
            let mut options = File::options();
            let options = options.read(true).write(true).create_new(true).mode(0o600);
            let file = match options.open(&path) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                result => result.map_err(StoreError::about(&path))?,
            };
            let partial = Self {
                file,
                path,
                is_at_path: true,
            };
            // Without support for locks, the file could be removed while it is in use.
            let locked = partial.file.try_lock().map_err(io::Error::from);
            locked.map_err(StoreError::about(&partial.path))?;
            return Ok(partial);
        }
        Err(StoreError::about(directory)(
            io::ErrorKind::AlreadyExists.into(),
        ))
    }

    /// Moves the file to its final path.
    pub(super) fn rename(mut self, path: &Path) -> io::Result<()> {
        fs::rename(&self.path, path)?;
        self.is_at_path = false;
        Ok(())
    }

    /// Returns whether a file is a partial one whose command no longer exists.
    pub(super) fn is_abandoned(path: &Path, name: &str) -> bool {
        is_partial(name)
            && open_for_lock(path)
                .is_ok_and(|file| !matches!(file.try_lock(), Err(TryLockError::WouldBlock)))
    }
}

/// Returns whether [`PartialFile::create`] could have chosen this name.
fn is_partial(name: &str) -> bool {
    let numbers = name.strip_prefix(PREFIX);
    let numbers = numbers.and_then(|numbers| numbers.split_once('-'));
    let is_number = |text: &str| text.parse::<u32>().is_ok();
    numbers.is_some_and(|(process, number)| is_number(process) && is_number(number))
}

impl Drop for PartialFile {
    fn drop(&mut self) {
        if self.is_at_path {
            // Otherwise, the next import removes the file.
            let _ = fs::remove_file(&self.path);
        }
    }
}
