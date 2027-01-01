//! The cache file of an image, and the detection of lost writes.
//!
//! The kernel writes the file to the storage some time after a piece has been stored. If this
//! fails, the kernel treats the data as written, and can drop it from memory at any time. A guest
//! then reads zeros or old data in its place, without an error. The kernel reports the failure only
//! once for each open file, so this module remembers it.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicBool, Ordering};

use kiln_file_sync::check_write_back;

use crate::ServerError;
use crate::read_only::reopen;

/// A cache file, which is open for writing.
#[derive(Debug)]
pub(super) struct CacheFile {
    /// The file.
    file: File,
    /// Whether the host has lost data of the file.
    has_lost_data: AtomicBool,
}

impl CacheFile {
    /// Returns the cache file in this open file.
    pub(super) fn new(file: File) -> Self {
        Self {
            file,
            has_lost_data: AtomicBool::new(false),
        }
    }

    /// Writes a piece at this position. Fails also if the host has lost an earlier one.
    pub(super) fn write(&self, content: &[u8], position: u64) -> Result<(), ServerError> {
        self.file.write_all_at(content, position)?;
        self.check()
    }

    /// Opens the file again for reading.
    pub(super) fn reopen(&self) -> io::Result<File> {
        reopen(&self.file)
    }

    /// Checks that the host has not lost data of the file. Once it has, this method always fails.
    pub(super) fn check(&self) -> Result<(), ServerError> {
        // `Image::new` has shown that the file supports the call.
        if check_write_back(&self.file).is_err() {
            self.lose_data();
        }
        if self.has_lost_data.load(Ordering::Relaxed) {
            return Err(ServerError::CacheLost);
        }
        Ok(())
    }

    /// Records the loss of data.
    pub(super) fn lose_data(&self) {
        self.has_lost_data.store(true, Ordering::Relaxed);
    }
}
