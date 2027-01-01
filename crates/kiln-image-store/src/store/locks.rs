//! Locks between the commands that use a store.
//!
//! All locks are ranges of one file, which stays in the directory. One range belongs to the store,
//! and one to each possible image. The kernel releases a lock when its process ends. macOS has no
//! such locks of ranges, so all images together have a second file there.

#[cfg_attr(not(target_os = "linux"), path = "locks/exclusive_byte/whole_file.rs")]
mod exclusive_byte;

use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::thread;
use std::time::Duration;

use kiln_oci_image::Digest;

use crate::error::StoreError;
use exclusive_byte::{file_of, try_lock};

/// The byte that belongs to the store. The other bytes belong to images.
const STORE: i64 = 0;

/// The interval between two attempts.
const INTERVAL: Duration = Duration::from_millis(20);

/// A lock, which ends on drop.
#[derive(Debug)]
pub(super) struct Lock {
    /// The open file description that holds the lock.
    _file: File,
}

impl Lock {
    /// Locks the store for a short change.
    pub(super) fn of_store(directory: &Path) -> Result<Self, StoreError> {
        Self::acquire(directory, STORE, &|| true, || {})
    }

    /// Locks an image for its conversion. Waits for other conversions of the image, unless
    /// `is_wanted` returns false.
    pub(super) fn of_image(
        directory: &Path,
        digest: &Digest,
        is_wanted: &dyn Fn() -> bool,
    ) -> Result<Self, StoreError> {
        // Two images with the same position only wait for each other without need.
        let start = digest.as_bytes().first_chunk().copied().unwrap_or_default();
        let position = i64::from_be_bytes(start) & i64::MAX;
        Self::acquire(directory, position.max(STORE + 1), is_wanted, || {
            log::info!("waiting for another command that converts the image {digest}");
        })
    }

    /// Locks one byte of the file. Calls `on_wait` once if another process has the lock.
    fn acquire(
        directory: &Path,
        position: i64,
        is_wanted: &dyn Fn() -> bool,
        on_wait: impl FnOnce(),
    ) -> Result<Self, StoreError> {
        let path = directory.join(file_of(position));
        let failed = StoreError::about(&path);
        let mut on_wait = Some(on_wait);
        loop {
            let mut options = File::options();
            let options = options.read(true).write(true).create(true).truncate(false);
            let file = options.mode(0o600).open(&path).map_err(&failed)?;
            while !try_lock(&file, position).map_err(&failed)? {
                if !is_wanted() {
                    return Err(StoreError::Cancelled);
                }
                if let Some(on_wait) = on_wait.take() {
                    on_wait();
                }
                thread::sleep(INTERVAL);
            }
            // The user can have removed the file. Others then lock a new one.
            if is_at(&file, &path) {
                return Ok(Self { _file: file });
            }
        }
    }
}

/// Returns whether a path still leads to an open file.
pub(super) fn is_at(file: &File, path: &Path) -> bool {
    let identity = |metadata: fs::Metadata| (metadata.dev(), metadata.ino());
    let at_path = fs::metadata(path).map(identity);
    file.metadata().map(identity).ok() == at_path.ok()
}
