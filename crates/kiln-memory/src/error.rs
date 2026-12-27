//! Errors of guest memory.

use std::error;
use std::io;
use std::sync::Arc;

use kiln_units::{ByteSize, GuestAddress};
use thiserror::Error;

use crate::RamRange;

/// The error of the creation of guest memory or of an access to it.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum MemoryError {
    /// The accessed range is not entirely in RAM.
    #[error("{size} at guest address {address} is not entirely in RAM")]
    OutOfBounds {
        /// The start of the access.
        address: GuestAddress,
        /// The size of the access.
        size: ByteSize,
    },
    /// The address of an atomic access is not aligned.
    #[error("guest address {address} is not a multiple of {alignment}")]
    Misaligned {
        /// The address.
        address: GuestAddress,
        /// The required alignment.
        alignment: ByteSize,
    },
    /// A range of the layout is empty, is not page-aligned, or does not follow the previous range
    /// with a gap in between.
    #[error("invalid RAM range at {} with a size of {}", range.start, range.size)]
    InvalidLayout {
        /// The first invalid range.
        range: RamRange,
    },
    /// The backing file is smaller than the memory.
    #[error("the memory file has a size of {actual}, but the guest requires {needed}")]
    FileTooSmall {
        /// The size of the file.
        actual: ByteSize,
        /// The size of the memory.
        needed: ByteSize,
    },
    /// The host has fewer free huge pages than the memory needs.
    #[error(
        "the host has too few free huge pages of {page_size} for {size} of guest memory: {source}"
    )]
    TooFewReservedPages {
        /// The size of all guest memory.
        size: ByteSize,
        /// The size of a page.
        page_size: ByteSize,
        /// The cause.
        source: io::Error,
    },
    /// Data could not be read from a file into the memory.
    #[error("cannot read {size} of a file into guest memory at {address}: {source}")]
    File {
        /// The guest address of the data.
        address: GuestAddress,
        /// The size of the data.
        size: ByteSize,
        /// The cause.
        source: io::Error,
    },
    /// The source of the memory content failed.
    #[error("cannot load the guest memory: {source}")]
    NotSupplied {
        /// The cause.
        source: Box<dyn error::Error + Send + Sync>,
    },
    /// Memory is mapped from a file that the host could not read.
    #[error("a file with guest memory was truncated, or its disk has failed")]
    FileLost,
    /// An attached file could not be read.
    #[error("the image of a pmem device was truncated, or its storage has failed")]
    AttachedFileLost,
    /// Withheld memory was lost and will never be provided.
    #[error("guest memory was lost: {cause}")]
    Lost {
        /// The cause.
        cause: Arc<MemoryError>,
    },
    /// The host refused an operation on the memory.
    #[error("cannot {action} {size} of guest memory: {source}")]
    Host {
        /// The operation, as a verb.
        action: &'static str,
        /// The size of the affected memory.
        size: ByteSize,
        /// The cause.
        source: io::Error,
    },
}

impl MemoryError {
    /// Returns the fix, if the text of the error does not contain it.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        let Self::TooFewReservedPages {
            size, page_size, ..
        } = self
        else {
            return None;
        };
        let count = size.as_u64().checked_div(page_size.as_u64())?;
        let kibibytes = page_size.as_u64() / 1024;
        Some(format!(
            "add {count} to `/sys/kernel/mm/hugepages/hugepages-{kibibytes}kB/nr_hugepages`, or \
             set `memory.huge_pages` to `transparent`"
        ))
    }
}
