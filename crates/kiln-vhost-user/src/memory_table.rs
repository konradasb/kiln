//! The guest memory in the format of the protocol.
//!
//! The back end maps the memory from its file. It receives the addresses of a queue as addresses
//! of the front end, and finds them in the table. The table does not need to contain the actual
//! addresses, so it contains the guest addresses plus a constant. The back end therefore does not
//! learn where the memory is mapped in the VMM process.

use std::os::fd::{AsFd, BorrowedFd};

use kiln_memory::{AttachedFile, GuestMemory, RamRange};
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

/// The guest memory in the format of the protocol.
#[derive(Debug)]
pub(crate) struct MemoryTable<'memory> {
    /// The payload of the message.
    pub(crate) payload: Vec<u8>,
    /// The file of each region.
    pub(crate) files: Vec<BorrowedFd<'memory>>,
}

impl<'memory> MemoryTable<'memory> {
    /// Returns the table for RAM, including the whole range for hotplugged memory, and for the
    /// images of pmem devices.
    ///
    /// The guest can use an image as the buffer of a request. The table contains the first images
    /// that a back end can map: those to which the guest writes, up to the maximum number of
    /// regions.
    pub(crate) fn of(
        memory: &'memory GuestMemory,
        images: &'memory [AttachedFile],
    ) -> Result<Self, BackEndError> {
        let file = memory.file().ok_or(BackEndError::PrivateMemory)?;
        let mut regions = Vec::new();
        for (range, _) in memory.regions() {
            let position = memory.position_in_whole_file(range.start);
            let position = position.ok_or(BackEndError::PrivateMemory)?;
            regions.push(region(range, position));
        }
        if regions.len() > MAX_REGIONS {
            let what = "support for so many regions of guest memory";
            return Err(BackEndError::Unsupported { what });
        }
        let mut files = vec![file.as_fd(); regions.len()];
        let shared = images
            .iter()
            .filter_map(|image| Some((image.range(), image.shared_file()?)));
        for (range, file) in shared.take(MAX_REGIONS.saturating_sub(regions.len())) {
            regions.push(region(range, 0));
            files.push(file.as_fd());
        }
        let count = u32::try_from(regions.len()).unwrap_or(u32::MAX);
        let mut payload = RegionCount { count, padding: 0 }.as_bytes().to_vec();
        payload.extend(regions.as_bytes());
        Ok(Self { payload, files })
    }
}

/// Describes memory that is mapped from this position in its file.
fn region(range: RamRange, file_position: u64) -> Region {
    Region {
        guest_address: range.start.as_u64(),
        size: range.size.as_u64(),
        front_end_address: front_end_address(range.start),
        file_position,
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use std::fs::File;

    use kiln_memory::{Backing, FileAccess, FileToAttach};
    use kiln_units::ByteSize;
    use rustix::fs::{MemfdFlags, memfd_create};
    use zerocopy::FromBytes;

    use super::*;

    /// Returns shared memory with this number of regions.
    fn memory(region_count: usize) -> GuestMemory {
        let starts = (0..).step_by(4 << 20).take(region_count);
        let ranges = starts.map(|start| RamRange {
            start: GuestAddress::new(start),
            size: ByteSize::from_mib(2),
        });
        GuestMemory::new(&ranges.collect::<Vec<_>>(), Backing::Memfd).unwrap()
    }

    #[test]
    fn the_number_of_regions_is_limited() {
        for (count, is_supported) in [(MAX_REGIONS, true), (MAX_REGIONS + 1, false)] {
            let table = MemoryTable::of(&memory(count), &[]).is_ok();
            assert_eq!(table, is_supported, "{count}");
        }
    }

    #[test]
    fn the_first_writable_images_are_in_the_table() {
        let memory = memory(2);
        let size = ByteSize::from_mib(2);
        let image = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
        image.set_len(size.as_u64()).unwrap();
        let mut files = [FileToAttach {
            file: &image,
            size,
            access: FileAccess::ReadWrite,
            start: None,
        }; MAX_REGIONS];
        files[0].access = FileAccess::ReadOnly;
        let images = memory.attach_files(&files).unwrap();
        let table = MemoryTable::of(&memory, &images).unwrap();
        assert_eq!(table.files.len(), MAX_REGIONS);
        let (_, regions) = RegionCount::read_from_prefix(&table.payload).unwrap();
        let addresses = regions.chunks(size_of::<Region>()).skip(2).map(|region| {
            let region = Region::read_from_bytes(region).unwrap();
            assert_eq!(region.file_position, 0);
            region.guest_address
        });
        let expected = images[1..MAX_REGIONS - 1].iter();
        assert!(addresses.eq(expected.map(|image| image.range().start.as_u64())));
    }
}
