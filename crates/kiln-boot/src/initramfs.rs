//! Placement of the initramfs.

use std::fs::File;

use kiln_memory::{GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

use crate::BootError;
use crate::image_loading::Image;
use crate::kernel::PlacedKernel;

/// Places the initramfs at the highest possible address below `limit`. The memory directly after
/// the kernel remains free, because the kernel uses it during the boot.
pub(crate) fn place<'file>(
    memory: &GuestMemory,
    file: &'file File,
    kernel: &PlacedKernel<'_>,
    limit: GuestAddress,
) -> Result<Image<'file>, BootError> {
    let metadata = file
        .metadata()
        .map_err(|source| BootError::ReadInitramfs { source })?;
    let size = ByteSize::from_bytes(metadata.len());
    let start = memory
        .boot_ranges()
        .filter_map(|range| highest_start(range, size, limit))
        .filter(|start| *start >= kernel.end)
        .max()
        .ok_or(BootError::InitramfsTooLarge {
            size,
            kernel_end: kernel.end,
        })?;
    Ok(Image {
        file,
        position: 0,
        size,
        address: start,
    })
}

/// Returns the highest page-aligned address in `range` at which `size` bytes fit into the range and
/// below `limit`.
fn highest_start(range: RamRange, size: ByteSize, limit: GuestAddress) -> Option<GuestAddress> {
    let end = range.start.checked_add(range.size)?.min(limit);
    let room = end.checked_offset_from(range.start)?.checked_sub(size)?;
    let page = 4096;
    let whole_pages = ByteSize::from_bytes(room.as_u64() / page * page);
    range.start.checked_add(whole_pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_is_the_highest_page_with_enough_space() {
        let range = RamRange {
            start: GuestAddress::new(0x1000),
            size: ByteSize::from_bytes(0x4000),
        };
        let start = |size, limit| {
            highest_start(range, ByteSize::from_bytes(size), GuestAddress::new(limit))
                .map(GuestAddress::as_u64)
        };
        assert_eq!(start(1, u64::MAX), Some(0x4000));
        assert_eq!(start(0x1001, u64::MAX), Some(0x3000));
        assert_eq!(start(0x1000, 0x3800), Some(0x2000));
        assert_eq!(start(0x4000, u64::MAX), Some(0x1000));
        assert_eq!(start(0x4001, u64::MAX), None);
        assert_eq!(start(1, 0x800), None);
    }
}
