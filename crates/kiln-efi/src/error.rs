//! Errors while creating the EFI tables.

use kiln_memory::MemoryError;
use kiln_units::GuestAddress;
use thiserror::Error;

/// Error while creating the EFI tables.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum EfiError {
    /// The kernel cannot map a range, because it is not aligned.
    #[error("the EFI memory region at {start} is not aligned to 64 KiB")]
    Unaligned {
        /// The start of the range.
        start: GuestAddress,
    },
    /// The tables exceed the area.
    #[error("the EFI tables exceed the limit of 64 KiB")]
    TooLarge,
    /// The guest has no RAM at the address of the tables.
    #[error("the guest has too little memory: {source}")]
    Memory {
        /// The cause.
        #[from]
        source: MemoryError,
    },
}
