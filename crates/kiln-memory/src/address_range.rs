//! The location of guest memory in this process.

use kiln_units::ByteSize;

use crate::{GuestMemory, MemoryError, RamRange};

/// A range of addresses in this process: `struct uffdio_range` of Linux.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub(crate) struct AddressRange {
    /// The first address.
    pub(crate) start: u64,
    /// The size in bytes.
    pub(crate) length: u64,
}

/// Returns the location of a range of guest memory in this process. Parts of the range may be
/// unplugged.
pub(crate) fn address_range(
    memory: &GuestMemory,
    range: RamRange,
) -> Result<AddressRange, MemoryError> {
    let host = memory.mapped_range(range)?;
    let address = ByteSize::from_usize(host.as_ptr().expose_provenance());
    Ok(AddressRange {
        start: address.as_u64(),
        length: range.size.as_u64(),
    })
}
