//! The division of a disk into block groups.
//!
//! Each group has 32768 blocks, a bitmap for its blocks, a bitmap for its inodes, and a table with
//! its inodes. With the feature `flex_bg`, the bitmaps and the tables can be anywhere on the disk.
//! Kiln writes them after the files, when it knows how many inodes the disk needs.

use std::iter::successors;
use std::ops::Range;

use super::{BLOCK_SIZE, DiskSettings, INODE_SIZE, VolumeError};

/// The number of blocks in a group: one bit in a bitmap of one block for each.
pub(super) const BLOCKS_PER_GROUP: u32 = 8 * BLOCK_SIZE;

/// The number of blocks in a group, for positions.
const BLOCKS_PER_GROUP_U64: u64 = 8 * 4096;

/// The size of a group descriptor, in bytes.
pub(super) const DESCRIPTOR_SIZE: u32 = 64;

/// The number of group descriptors in a block.
const DESCRIPTORS_PER_BLOCK: u32 = BLOCK_SIZE / DESCRIPTOR_SIZE;

/// The number of inodes in a block.
const INODES_PER_BLOCK: u32 = BLOCK_SIZE / INODE_SIZE;

/// The usual number of inodes in a group. This is one for each 16 KiB, as in `mke2fs`.
const DEFAULT_INODES_PER_GROUP: u32 = 8192;

/// The maximum number of inodes in a group.
const MAX_INODES_PER_GROUP: u32 = 8 * BLOCK_SIZE;

/// The number of blocks in the journal, for disks with fewer blocks than the first number. `mke2fs`
/// has the same values, but larger journals for larger disks.
const JOURNAL_SIZES: [(u64, u32); 2] = [(256 << 10, 4096), (512 << 10, 8192)];

/// The number of blocks in the journal of a larger disk: 64 MiB.
const MAX_JOURNAL_SIZE: u32 = 16384;

/// What a disk must have space for.
#[derive(Clone, Copy, Debug)]
pub(super) struct Demand {
    /// The end of the blocks that already contain files.
    pub(super) used_end: u64,
    /// The number of these blocks, without those of removed files.
    pub(super) used: u64,
    /// The maximum number of blocks for directories and other structures that are not written yet.
    pub(super) pending: u64,
    /// The number of inodes.
    pub(super) inodes: u32,
}

/// The division of a disk.
#[derive(Clone, Copy, Debug)]
pub(super) struct Geometry {
    /// The number of groups.
    pub(super) groups: u32,
    /// The number of inodes in each group.
    pub(super) inodes_per_group: u32,
}

impl Geometry {
    /// Chooses the smallest disk with at least `min_groups` groups that has space for its content
    /// and for the free space in the settings. The gaps that removed files have left count as free
    /// space only if the disk would otherwise be too large, because the journal and the tables need
    /// contiguous blocks.
    ///
    /// # Errors
    ///
    /// Fails if the disk would be larger than the settings allow.
    pub(super) fn new(
        demand: Demand,
        settings: &DiskSettings,
        min_groups: u32,
    ) -> Result<Self, VolumeError> {
        let free = settings.free_space.as_u64().div_ceil(BLOCK_SIZE.into());
        let additional = demand.pending.saturating_add(free);
        let content = demand.used_end.saturating_add(additional);
        let max_groups = max_groups(settings);
        let mut groups = min_groups;
        while groups <= max_groups {
            let geometry = Self::with_groups(groups, demand.inodes);
            let needed = content.saturating_add(geometry.overhead());
            let needed = needed.div_ceil(BLOCKS_PER_GROUP_U64);
            let needed = needed.max(demand.inodes.div_ceil(MAX_INODES_PER_GROUP).into());
            if needed <= groups.into() {
                return Ok(geometry);
            }
            // The overhead grows with the number of groups, so the next attempt can fail again.
            groups = u32::try_from(needed).unwrap_or(u32::MAX);
        }
        let largest = Self::with_groups(max_groups.max(1), demand.inodes);
        let content = demand.used.saturating_add(additional);
        let is_large_enough = content.saturating_add(largest.overhead()) <= largest.blocks()
            && demand.inodes <= largest.inodes()
            && max_groups > 0;
        is_large_enough.then_some(largest).ok_or(VolumeError::Full)
    }

    /// Returns a disk with this number of groups, and with at least as many free inodes as used
    /// ones if possible.
    fn with_groups(groups: u32, inodes: u32) -> Self {
        let wanted = inodes.saturating_mul(2).div_ceil(groups);
        let wanted = wanted.clamp(DEFAULT_INODES_PER_GROUP, MAX_INODES_PER_GROUP);
        Self {
            groups,
            inodes_per_group: wanted.next_multiple_of(INODES_PER_BLOCK),
        }
    }

    /// Returns the number of blocks for the structures of the filesystem.
    pub(super) fn overhead(self) -> u64 {
        let per_group = u64::from(self.table_blocks()).saturating_add(2);
        let copies = backup_groups(self.groups).count();
        let copies = u64::try_from(copies).unwrap_or(u64::MAX);
        let per_copy = u64::from(self.descriptor_blocks()).saturating_add(1);
        per_group
            .saturating_mul(self.groups.into())
            .saturating_add(copies.saturating_mul(per_copy))
            .saturating_add(self.journal_blocks().into())
    }

    /// Returns the number of blocks on the disk.
    pub(super) fn blocks(self) -> u64 {
        u64::from(self.groups).saturating_mul(BLOCKS_PER_GROUP_U64)
    }

    /// Returns the number of inodes on the disk.
    pub(super) fn inodes(self) -> u32 {
        self.groups.saturating_mul(self.inodes_per_group)
    }

    /// Returns the number of blocks in the table with the inodes of a group.
    pub(super) fn table_blocks(self) -> u32 {
        self.inodes_per_group.div_ceil(INODES_PER_BLOCK)
    }

    /// Returns the number of blocks with group descriptors.
    pub(super) fn descriptor_blocks(self) -> u32 {
        descriptor_blocks(self.groups)
    }

    /// Returns the number of blocks in the journal.
    pub(super) fn journal_blocks(self) -> u32 {
        let blocks = self.blocks();
        JOURNAL_SIZES
            .iter()
            .find(|(limit, _)| blocks < *limit)
            .map_or(MAX_JOURNAL_SIZE, |(_, size)| *size)
    }
}

/// Returns the maximum number of groups.
pub(super) fn max_groups(settings: &DiskSettings) -> u32 {
    let blocks = settings.max_size.as_u64() / u64::from(BLOCK_SIZE);
    u32::try_from(blocks / BLOCKS_PER_GROUP_U64).unwrap_or(u32::MAX)
}

/// Returns the number of blocks for the descriptors of `groups` groups.
pub(super) fn descriptor_blocks(groups: u32) -> u32 {
    groups.div_ceil(DESCRIPTORS_PER_BLOCK)
}

/// Returns the blocks of a group.
pub(super) fn blocks_of(group: u32) -> Range<u64> {
    let start = u64::from(group).saturating_mul(BLOCKS_PER_GROUP_U64);
    start..start.saturating_add(BLOCKS_PER_GROUP_U64)
}

/// Returns the blocks at the start of a group that contain the superblock and the group descriptors
/// of a disk with `groups` groups.
pub(super) fn backup_blocks(group: u32, groups: u32) -> Range<u64> {
    let start = blocks_of(group).start;
    let length = u64::from(descriptor_blocks(groups)).saturating_add(1);
    start..start.saturating_add(length)
}

/// Returns the groups that start with a copy of the superblock and the group descriptors, and group
/// 0, which contains the originals.
pub(super) fn backup_groups(groups: u32) -> impl Iterator<Item = u32> {
    (0..groups).filter(|group| has_backup(*group))
}

/// Returns whether a group starts with the superblock or a copy of it. These are 0, 1, and the
/// powers of 3, 5 and 7.
pub(super) fn has_backup(group: u32) -> bool {
    let is_power = |base: u32| {
        let mut powers = successors(Some(base), |power| power.checked_mul(base));
        powers.find(|power| *power >= group) == Some(group)
    };
    group <= 1 || [3, 5, 7].into_iter().any(is_power)
}

#[cfg(test)]
mod tests {
    use kiln_units::ByteSize;

    use super::*;

    /// Returns the geometry for a demand, on a disk with up to 1 TiB.
    fn geometry(used_end: u64, inodes: u32, free_gib: u32) -> Result<Geometry, VolumeError> {
        let demand = Demand {
            used_end,
            used: used_end,
            pending: 0,
            inodes,
        };
        let settings = DiskSettings {
            free_space: ByteSize::from_gib(free_gib),
            max_size: ByteSize::from_gib(1024),
        };
        Geometry::new(demand, &settings, 1)
    }

    #[test]
    fn a_disk_has_space_for_its_content_and_free_space() {
        let small = geometry(100, 20, 0).unwrap();
        assert_eq!((small.groups, small.inodes_per_group), (1, 8192));
        let large = geometry(100, 20, 8).unwrap();
        // 8 GiB, and less than 256 MiB for the structures.
        assert_eq!((large.groups, large.inodes_per_group), (66, 8192));
    }

    #[test]
    fn a_disk_has_space_for_many_inodes() {
        let many = geometry(100, 300_000, 0).unwrap();
        assert!(many.groups * many.inodes_per_group >= 300_000, "{many:?}");
        let half_used = geometry(100, 400_000, 8).unwrap();
        assert!(half_used.groups * half_used.inodes_per_group >= 800_000);
    }

    #[test]
    fn a_disk_that_is_too_large_is_refused() {
        geometry(100, 20, 1024).unwrap_err();
        geometry(u64::MAX, 20, 0).unwrap_err();
    }

    #[test]
    fn backups_are_in_the_powers_of_three_numbers() {
        let groups: Vec<_> = backup_groups(130).collect();
        assert_eq!(groups, [0, 1, 3, 5, 7, 9, 25, 27, 49, 81, 125]);
    }
}
