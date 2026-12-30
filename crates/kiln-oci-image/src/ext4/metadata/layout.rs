//! The size of the disk, and the positions of its bitmaps, its tables of inodes and its journal.
//!
//! The tables and the journal need contiguous blocks. They are allocated before anything else is
//! written, so that the disk can still grow if a gap is too small for them.

use std::ops::Range;

use crate::ext4::block_allocator::BlockAllocator;
use crate::ext4::geometry::{self, Demand, Geometry};
use crate::ext4::{DiskSettings, VolumeError};

/// The positions of the structures of each group.
pub(super) struct GroupLayout {
    /// The block with the bitmap of the blocks.
    pub(super) block_bitmap: u64,
    /// The block with the bitmap of the inodes.
    pub(super) inode_bitmap: u64,
    /// The first block of the table with the inodes.
    pub(super) inode_table: u64,
    /// The number of inodes that are directories.
    pub(super) directories: u32,
}

/// The positions of all structures with a fixed size.
pub(super) struct DiskLayout {
    /// The division of the disk.
    pub(super) geometry: Geometry,
    /// The groups.
    pub(super) groups: Vec<GroupLayout>,
    /// The blocks of the journal.
    pub(super) journal: Range<u64>,
    /// The free blocks of the disk, without those of the structures.
    pub(super) allocator: BlockAllocator,
}

impl DiskLayout {
    /// Chooses the size of the disk, and allocates its structures. `allocator` contains the free
    /// blocks of a disk with the maximum size, and `pending` is the maximum number of blocks for
    /// everything else that is not written yet.
    ///
    /// # Errors
    ///
    /// Fails if the disk would be larger than the settings allow.
    pub(super) fn new(
        allocator: &BlockAllocator,
        settings: &DiskSettings,
        pending: u64,
        inodes: u32,
    ) -> Result<Self, VolumeError> {
        let max_groups = geometry::max_groups(settings);
        let max_blocks = geometry::blocks_of(max_groups).start;
        let demand = Demand {
            used_end: allocator.used_end(),
            used: max_blocks.saturating_sub(allocator.free_blocks()),
            pending,
            inodes,
        };
        let mut min_groups = 1;
        loop {
            let geometry = Geometry::new(demand, settings, min_groups)?;
            match Self::allocate(allocator.clone(), geometry, max_groups) {
                // The free blocks are enough, but a copy of the superblock divides them.
                Err(VolumeError::Full) if geometry.groups < max_groups => {
                    min_groups = geometry.groups.saturating_add(1);
                }
                result => return result,
            }
        }
    }

    /// Allocates the bitmaps and the tables of all groups, and the journal.
    fn allocate(
        mut allocator: BlockAllocator,
        geometry: Geometry,
        max_groups: u32,
    ) -> Result<Self, VolumeError> {
        // A disk with the maximum size would have had more descriptors.
        for group in geometry::backup_groups(geometry.groups) {
            let used = geometry::backup_blocks(group, geometry.groups);
            allocator.release(used.end..geometry::backup_blocks(group, max_groups).end);
        }
        allocator.truncate(geometry.blocks());

        let mut one_for_each_group = |count: u32| {
            (0..geometry.groups)
                .map(|_| Ok(allocator.allocate_contiguous(count.into())?.start))
                .collect::<Result<Vec<_>, VolumeError>>()
        };
        let block_bitmaps = one_for_each_group(1)?;
        let inode_bitmaps = one_for_each_group(1)?;
        let inode_tables = one_for_each_group(geometry.table_blocks())?;
        let bitmaps = block_bitmaps.into_iter().zip(inode_bitmaps);
        let groups =
            bitmaps
                .zip(inode_tables)
                .map(|((block_bitmap, inode_bitmap), inode_table)| GroupLayout {
                    block_bitmap,
                    inode_bitmap,
                    inode_table,
                    directories: 0,
                });
        let groups = groups.collect();
        let journal = allocator.allocate_contiguous(geometry.journal_blocks().into())?;
        Ok(Self {
            geometry,
            groups,
            journal,
            allocator,
        })
    }
}

#[cfg(test)]
mod tests {
    use kiln_units::ByteSize;

    use super::*;

    /// Returns the number of groups of a disk without free space whose content ends at a block.
    fn groups(used_end: u64) -> u32 {
        let settings = DiskSettings {
            free_space: ByteSize::from_bytes(0),
            max_size: ByteSize::from_gib(1024),
        };
        let mut allocator = BlockAllocator::new(geometry::blocks_of(8192).start);
        for group in geometry::backup_groups(8192) {
            allocator.reserve(&geometry::backup_blocks(group, 8192));
        }
        while allocator.used_end() < used_end {
            let rest = used_end - allocator.used_end();
            allocator.allocate(rest).unwrap();
        }
        let layout = DiskLayout::new(&allocator, &settings, 1, 10).unwrap();
        layout.geometry.groups
    }

    /// Group 49 starts with a copy of the superblock. If the disk ends with this group, the tables
    /// do not fill the blocks before the copy, and the journal does not fit after it.
    #[test]
    fn a_disk_grows_if_the_journal_does_not_fit_into_a_gap() {
        assert_eq!(groups(1_595_000), 50);
        assert_eq!(groups(1_596_000), 51);
        assert_eq!(groups(1_596_500), 51);
    }
}
