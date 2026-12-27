//! Merging of disk layers, which requires no VM.

use std::path::{Path, PathBuf};

use kiln_block::DiskError;
use kiln_error_codes::ErrorCode;
use thiserror::Error;

use crate::machine::code_of_disk_error;

/// The reason why layers cannot be merged.
#[derive(Debug, Error)]
#[error("cannot merge the disk layers: {0}")]
pub struct MergeError(#[from] DiskError);

impl MergeError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        code_of_disk_error(&self.0)
    }
}

/// Merges consecutive layers of a disk into a new file, which can replace them. The layers may be
/// in use.
///
/// # Errors
///
/// Fails if the layers are not consecutive, starting with the lowest one, or if the file already
/// exists or cannot be written. On failure, no new file remains.
pub fn merge_layers(
    layers: &[PathBuf],
    merged: &Path,
    is_wanted: impl Fn() -> bool,
) -> Result<(), MergeError> {
    Ok(kiln_block::merge_layers(layers, merged, is_wanted)?)
}
