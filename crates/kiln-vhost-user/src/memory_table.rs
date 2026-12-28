//! The guest memory in the format of the protocol.
//!
//! The back end maps the memory from its file. It receives the addresses of a queue as addresses
//! of the front end, and finds them in the table. The table does not need to contain the actual
//! addresses, so it contains the guest addresses plus a constant. The back end therefore does not
//! learn where the memory is mapped in the VMM process.

use std::os::fd::{AsFd, BorrowedFd};

use kiln_memory::GuestMemory;
use kiln_units::GuestAddress;
use zerocopy::IntoBytes;

use crate::BackEndError;
use crate::message::{Region, RegionCount};

/// The difference between a guest address and its address in the table. Some back ends regard a
/// zero as a missing address.
const OFFSET: u64 = 1 << 44;

/// The maximum number of regions that every back end supports.
const MAX_REGIONS: usize = 8;

/// Returns the address in the table for a guest address.
pub(crate) fn front_end_address(address: GuestAddress) -> u64 {
    // No guest has memory near the end of the address space.
    address.as_u64().saturating_add(OFFSET)
}

/// Returns the payload for the memory, and the file of each region.
pub(crate) fn memory_table(
    memory: &GuestMemory,
) -> Result<(Vec<u8>, Vec<BorrowedFd<'_>>), BackEndError> {
    let file = memory.file().ok_or(BackEndError::PrivateMemory)?;
    let mut regions = Vec::new();
    for (range, _) in memory.regions() {
        let position = memory.position_in_whole_file(range.start);
        regions.push(Region {
            guest_address: range.start.as_u64(),
            size: range.size.as_u64(),
            front_end_address: front_end_address(range.start),
            file_position: position.ok_or(BackEndError::PrivateMemory)?,
        });
    }
    let count = u32::try_from(regions.len()).ok();
    let Some(count) = count.filter(|_| regions.len() <= MAX_REGIONS) else {
        let what = "support for so many regions of guest memory";
        return Err(BackEndError::Unsupported { what });
    };
    let mut table = RegionCount { count, padding: 0 }.as_bytes().to_vec();
    table.extend(regions.as_bytes());
    Ok((table, vec![file.as_fd(); regions.len()]))
}

#[cfg(test)]
mod tests {
    use kiln_memory::{Backing, RamRange};
    use kiln_units::ByteSize;

    use super::*;

    #[test]
    fn the_number_of_regions_is_limited() {
        for (count, is_supported) in [(MAX_REGIONS, true), (MAX_REGIONS + 1, false)] {
            let starts = (0..).step_by(4 << 20).take(count);
            let ranges: Vec<_> = starts
                .map(|start| RamRange {
                    start: GuestAddress::new(start),
                    size: ByteSize::from_mib(2),
                })
                .collect();
            let memory = GuestMemory::new(&ranges, Backing::Memfd).unwrap();
            assert_eq!(memory_table(&memory).is_ok(), is_supported, "{count}");
        }
    }
}
