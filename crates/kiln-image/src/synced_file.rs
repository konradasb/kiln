//! The descriptor with which the VMM makes the writes of a guest durable.
//!
//! Linux reports a write error once for each open file, and then treats the lost data as written.
//! The next sync succeeds. A failure is therefore recorded, because a repeated snapshot or
//! migration would otherwise succeed although data was lost. The same applies to a failed flush of
//! the guest, whose error the host may not report to the VMM.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::atomic::Ordering;

use thiserror::Error;

use crate::synchronization::{AtomicBool, AtomicUsize};

/// The file of a writable image for syncs by the VMM.
#[derive(Debug)]
pub struct SyncedFile {
    /// The file.
    file: File,
    /// Whether the flushes of the guest use the same open file.
    serves_guest: bool,
    /// Whether a sync has failed.
    has_failed: AtomicBool,
    /// The number of syncs in flight.
    syncs_in_flight: AtomicUsize,
    /// Whether a flush of the guest has failed.
    has_failed_flush: AtomicBool,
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
            syncs_in_flight: AtomicUsize::new(0),
            has_failed_flush: AtomicBool::new(false),
            has_unanswered_failure: AtomicBool::new(false),
        }
    }

    /// Makes the file durable with `sync`.
    ///
    /// # Errors
    ///
    /// Fails if `sync` fails, or if an earlier one or a flush of the guest has failed.
    pub fn sync_with(&self, sync: impl FnOnce(&File) -> io::Result<()>) -> io::Result<()> {
        self.check_syncs()?;
        self.syncs_in_flight.fetch_add(1, Ordering::AcqRel);
        let synced = sync(&self.file);
        if synced.is_err() {
            self.has_failed.store(true, Ordering::Release);
        }
        self.syncs_in_flight.fetch_sub(1, Ordering::AcqRel);
        synced?;
        // A flush at the same time may have consumed the error.
        self.check_syncs()
    }

    /// Checks that no sync and no flush of the guest has failed.
    pub(crate) fn check_syncs(&self) -> io::Result<()> {
        if self.has_failed_flush.load(Ordering::Acquire) {
            return Err(io::Error::other(SyncFailed));
        }
        self.check()
    }

    /// Records that a flush of the guest has failed.
    pub(crate) fn note_failed_flush(&self) {
        self.has_failed_flush.store(true, Ordering::Release);
    }

    /// Records that a flush of the guest has failed, but that the guest receives no response.
    pub(crate) fn note_unanswered_failure(&self) {
        self.note_failed_flush();
        self.has_unanswered_failure.store(true, Ordering::Release);
    }

    /// Checks that nothing has consumed an error that a flush of the guest must report. Returns a
    /// temporary error if this is not known yet, because the VMM syncs the same open file.
    pub(crate) fn check_flush(&self) -> io::Result<()> {
        if self.has_unanswered_failure.load(Ordering::Acquire) {
            return Err(io::Error::other(SyncFailed));
        }
        if !self.serves_guest {
            return Ok(());
        }
        if self.syncs_in_flight.load(Ordering::Acquire) > 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.check()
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
