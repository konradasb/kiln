//! The descriptor with which the VMM makes the writes of a guest durable.
//!
//! Linux reports a write error once for each open file, and then treats the lost data as written.
//! The next sync succeeds. A failure is therefore recorded, because a repeated snapshot or
//! migration would otherwise succeed although data was lost.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::atomic::{AtomicBool, Ordering};

use thiserror::Error;

/// The file of a writable image for syncs by the VMM.
#[derive(Debug)]
pub struct SyncedFile {
    /// The file.
    file: File,
    /// Whether the flushes of the guest use the same open file.
    serves_guest: bool,
    /// Whether a sync has failed.
    has_failed: AtomicBool,
    /// Whether a flush of the guest has failed without a response.
    has_unanswered_failure: AtomicBool,
}

/// Error after a failed sync: an unknown part of the image may be lost.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("a previous sync of the disk failed, so data may be lost")]
struct SyncFailed;

impl SyncedFile {
    /// Returns the file for syncs. `serves_guest` is whether it is the same open file as the one
    /// that the guest uses.
    pub(crate) fn new(file: File, serves_guest: bool) -> Self {
        Self {
            file,
            serves_guest,
            has_failed: AtomicBool::new(false),
            has_unanswered_failure: AtomicBool::new(false),
        }
    }

    /// Makes the file durable with `sync`.
    ///
    /// # Errors
    ///
    /// Fails if `sync` fails, or if an earlier one has failed.
    pub fn sync_with(&self, sync: impl FnOnce(&File) -> io::Result<()>) -> io::Result<()> {
        self.check()?;
        sync(&self.file).inspect_err(|_| self.has_failed.store(true, Ordering::Release))
    }

    /// Records that a flush of the guest has failed, but that the guest receives no response.
    pub(crate) fn note_unanswered_failure(&self) {
        self.has_unanswered_failure.store(true, Ordering::Release);
    }

    /// Checks that nothing has consumed an error that a flush of the guest must report.
    pub(crate) fn check_flush(&self) -> io::Result<()> {
        if self.has_unanswered_failure.load(Ordering::Acquire) {
            return Err(io::Error::other(SyncFailed));
        }
        if self.serves_guest {
            self.check()
        } else {
            Ok(())
        }
    }

    /// Checks that no sync has failed.
    fn check(&self) -> io::Result<()> {
        if self.has_failed.load(Ordering::Acquire) {
            return Err(io::Error::other(SyncFailed));
        }
        Ok(())
    }
}

impl AsFd for SyncedFile {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}
