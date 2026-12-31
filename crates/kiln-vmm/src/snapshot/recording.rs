//! The recording of the working set of a restored guest, for later restores.

use std::fs::File;

use kiln_error_codes::ErrorCode;
use kiln_memory::MemoryError;
use kiln_snapshot::{SnapshotId, WorkingSetError};
use thiserror::Error;

use super::files::problem_of;

/// An error of a recording. The VM is unchanged.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum RecordError {
    /// The working set is unknown.
    #[error("the working set of the guest is unknown: {reason}")]
    NotKnown {
        /// The reason.
        reason: &'static str,
    },
    /// The VM was restored from another snapshot.
    #[error("the VM was restored from the snapshot {origin}, not from {snapshot}")]
    OtherSnapshot {
        /// The snapshot of the VM.
        origin: SnapshotId,
        /// The requested snapshot.
        snapshot: SnapshotId,
    },
    /// A snapshot of the VM is in progress.
    #[error("a snapshot of the VM is in progress")]
    SnapshotInProgress,
    /// The working set cannot be written to this file.
    #[error("cannot write the working set: the file {problem}")]
    WrongFile {
        /// The reason.
        problem: &'static str,
    },
    /// The working set cannot be written.
    #[error("cannot write the working set: {0}")]
    NotWritten(#[from] WorkingSetError),
    /// The host cannot provide the working set.
    #[error(transparent)]
    Memory(#[from] MemoryError),
}

impl RecordError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotKnown { .. } | Self::OtherSnapshot { .. } => ErrorCode::WorkingSetUnknown,
            Self::SnapshotInProgress => ErrorCode::SnapshotInProgress,
            Self::WrongFile { .. } | Self::NotWritten(_) => ErrorCode::SnapshotNotWritten,
            Self::Memory(_) => ErrorCode::HostExhausted,
        }
    }

    /// Returns the fix, if the text of the error does not contain it.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::Memory(error) => error.fix(),
            _ => None,
        }
    }
}

/// Checks that the file is suitable, as far as this is known in advance.
pub(crate) fn check_file(file: &File) -> Result<(), RecordError> {
    match problem_of(file) {
        Ok(None) => Ok(()),
        Ok(Some(problem)) => Err(RecordError::WrongFile { problem }),
        Err(source) => Err(RecordError::NotWritten(source.into())),
    }
}
