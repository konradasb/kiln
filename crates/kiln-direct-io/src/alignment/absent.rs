//! The answers of a system without `O_DIRECT`: every open file uses the page cache.

use std::fs::File;

use super::{Alignment, AlignmentError};

/// No flag, because this system has none for direct I/O.
pub(super) const DIRECT_FLAG: i32 = 0;

/// Returns false.
pub(super) fn is_direct(_file: &File) -> bool {
    false
}

impl Alignment {
    /// Returns an error, because this system does not support direct I/O.
    ///
    /// # Errors
    ///
    /// Always.
    pub fn of(_file: &File) -> Result<Self, AlignmentError> {
        Err(AlignmentError::NotSupported)
    }

    /// Returns nothing, because every file uses the page cache.
    #[must_use]
    pub fn of_passed(_file: &File) -> Option<Self> {
        None
    }
}
