//! The parts of this crate that need the page tables or the file calls of Linux.
//!
//! The types for the page tables have no values on this system. Their constructors return an error
//! that names the missing feature.

use std::convert::Infallible;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::ops::Range;
use std::os::fd::{AsFd, BorrowedFd};

use kiln_units::{ByteSize, GuestAddress};

use crate::{GuestMemory, MemoryError, RamRange};

/// Returns the error for an operation that needs the page tables of Linux.
fn unsupported(action: &'static str, size: ByteSize) -> MemoryError {
    MemoryError::Host {
        action,
        size,
        source: io::Error::new(ErrorKind::Unsupported, "this requires Linux"),
    }
}

/// Memory whose content arrives after the first access. No value of this type exists.
#[derive(Debug)]
pub struct WithheldMemory(Infallible);

impl WithheldMemory {
    /// Returns that the kernel cannot provide withheld memory.
    #[must_use]
    pub fn is_supported() -> Option<bool> {
        Some(false)
    }

    /// Fails, because withheld memory requires Linux.
    ///
    /// # Errors
    ///
    /// Always.
    pub fn new(_memory: &GuestMemory, ranges: &[RamRange]) -> Result<Self, MemoryError> {
        let size = ranges.iter().fold(ByteSize::ZERO, |sum, range| {
            sum.checked_add(range.size).unwrap_or(sum)
        });
        Err(unsupported("withhold", size))
    }

    /// Provides a range by moving it from the same addresses of `source`.
    ///
    /// # Errors
    ///
    /// No caller exists.
    pub fn provide(&self, _source: &GuestMemory, _range: RamRange) -> Result<(), MemoryError> {
        match self.0 {}
    }

    /// Provides a range as zeros.
    ///
    /// # Errors
    ///
    /// No caller exists.
    pub fn provide_zeros(&self, _range: RamRange) -> Result<(), MemoryError> {
        match self.0 {}
    }

    /// Provides a zero page for a blocked access to a page whose content is not missing.
    ///
    /// # Errors
    ///
    /// No caller exists.
    pub fn provide_again(&self, _address: GuestAddress) -> Result<(), MemoryError> {
        match self.0 {}
    }

    /// Ends the withholding of a range.
    ///
    /// # Errors
    ///
    /// No caller exists.
    pub fn release(&self, _range: RamRange) -> Result<(), MemoryError> {
        match self.0 {}
    }

    /// Returns the next address that a thread has accessed.
    #[must_use]
    pub fn take_wanted(&self) -> Option<GuestAddress> {
        match self.0 {}
    }
}

impl AsFd for WithheldMemory {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match self.0 {}
    }
}

/// The used pages, as page numbers from the first region without the gaps between regions.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UsedPages {
    /// The pages that were only read, in ascending order.
    pub read: Vec<Range<u64>>,
    /// The pages that were written, in ascending order.
    pub written: Vec<Range<u64>>,
}

/// A monitor for the used pages of guest memory. No value of this type exists.
#[derive(Debug)]
pub struct PageUse(Infallible);

impl PageUse {
    /// Returns that the kernel cannot report the used pages.
    #[must_use]
    pub fn is_supported() -> Option<bool> {
        Some(false)
    }

    /// Fails, because the used pages can be counted only on Linux.
    ///
    /// # Errors
    ///
    /// Always.
    pub fn begin(memory: &GuestMemory) -> Result<Self, MemoryError> {
        let size = ByteSize::from_bytes(memory.whole_file_size());
        Err(unsupported("count the uses of", size))
    }

    /// Returns the pages that have been used so far.
    ///
    /// # Errors
    ///
    /// No caller exists.
    pub fn pages(&self) -> Result<UsedPages, MemoryError> {
        match self.0 {}
    }
}

/// Syncs two files, one after the other. This system has no sync in the background.
#[derive(Debug, Default)]
pub struct JointSync(());

impl JointSync {
    /// Syncs both files, and returns both results.
    pub fn sync(&mut self, first: &File, second: &File) -> [io::Result<()>; 2] {
        [
            kiln_file_sync::sync_all(first),
            kiln_file_sync::sync_all(second),
        ]
    }

    /// Syncs a file, and calls `work` once before.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot write the file.
    pub fn sync_during(&mut self, file: &File, work: &mut dyn FnMut()) -> io::Result<()> {
        work();
        kiln_file_sync::sync_all(file)
    }
}

/// Does nothing. The function is only a hint, and this system writes files back by itself.
///
/// # Errors
///
/// Never.
pub fn begin_write_back(_file: &File, _positions: Range<u64>) -> io::Result<()> {
    Ok(())
}

/// Does nothing. After a failed write-back, this system keeps the data in memory, and writes it
/// again.
///
/// # Errors
///
/// Never.
pub fn check_write_back(_file: &File) -> io::Result<()> {
    Ok(())
}
