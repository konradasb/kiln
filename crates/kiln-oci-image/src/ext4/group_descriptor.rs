//! Group descriptors, which contain the positions of the bitmaps and the inodes of each group.

use kiln_crc32c::continue_crc32c;
use zerocopy::little_endian::{U16, U32};
use zerocopy::{Immutable, IntoBytes};

use super::inode::{halves, words};

/// Flag: no inode of the group is in use, and its bitmap is not written.
pub(super) const INODES_UNINITIALIZED: u16 = 1;

/// Flag: no block of the group is in use, except the copy of the superblock. The bitmap is not
/// written.
pub(super) const BLOCKS_UNINITIALIZED: u16 = 2;

/// Flag: the unused inodes are zero. Without it, the kernel writes zeros after the first mount.
pub(super) const INODES_ZEROED: u16 = 4;

/// The properties of a group.
#[derive(Clone, Copy, Debug)]
pub(super) struct GroupProperties {
    /// The block with the bitmap of the blocks.
    pub(super) block_bitmap: u64,
    /// The block with the bitmap of the inodes.
    pub(super) inode_bitmap: u64,
    /// The first block of the table with the inodes.
    pub(super) inode_table: u64,
    /// The number of free blocks.
    pub(super) free_blocks: u32,
    /// The number of free inodes.
    pub(super) free_inodes: u32,
    /// The number of inodes that are directories.
    pub(super) directories: u32,
    /// The flags.
    pub(super) flags: u16,
    /// The checksum of the bitmap of the blocks.
    pub(super) block_bitmap_checksum: u32,
    /// The checksum of the bitmap of the inodes.
    pub(super) inode_bitmap_checksum: u32,
}

/// The format of a group descriptor on the disk. The fields without a suffix contain the low bits,
/// and those with the suffix `high` the high bits.
#[derive(Immutable, IntoBytes)]
#[repr(C)]
pub(super) struct GroupDescriptor {
    /// The block with the bitmap of the blocks.
    block_bitmap: U32,
    /// The block with the bitmap of the inodes.
    inode_bitmap: U32,
    /// The first block of the table with the inodes.
    inode_table: U32,
    /// The number of free blocks.
    free_blocks: U16,
    /// The number of free inodes.
    free_inodes: U16,
    /// The number of inodes that are directories.
    directories: U16,
    /// The flags.
    flags: U16,
    /// The block with the bitmap for snapshots, which Linux does not support.
    exclude_bitmap: U32,
    /// The checksum of the bitmap of the blocks.
    block_bitmap_checksum: U16,
    /// The checksum of the bitmap of the inodes.
    inode_bitmap_checksum: U16,
    /// The number of inodes at the end of the table that were never used.
    unused_inodes: U16,
    /// The checksum of the descriptor.
    checksum: U16,
    /// The block with the bitmap of the blocks.
    block_bitmap_high: U32,
    /// The block with the bitmap of the inodes.
    inode_bitmap_high: U32,
    /// The first block of the table with the inodes.
    inode_table_high: U32,
    /// The number of free blocks.
    free_blocks_high: U16,
    /// The number of free inodes.
    free_inodes_high: U16,
    /// The number of inodes that are directories.
    directories_high: U16,
    /// The number of inodes at the end of the table that were never used.
    unused_inodes_high: U16,
    /// The block with the bitmap for snapshots.
    exclude_bitmap_high: U32,
    /// The checksum of the bitmap of the blocks.
    block_bitmap_checksum_high: U16,
    /// The checksum of the bitmap of the inodes.
    inode_bitmap_checksum_high: U16,
    /// Unused bytes.
    reserved: U32,
}

impl GroupDescriptor {
    /// Returns the descriptor of a group. `seed` is the start of the checksums of the filesystem.
    pub(super) fn new(group: u32, properties: &GroupProperties, seed: u32) -> Self {
        const { assert!(size_of::<Self>() == 64) };
        let (block_bitmap, block_bitmap_high) = words(properties.block_bitmap);
        let (inode_bitmap, inode_bitmap_high) = words(properties.inode_bitmap);
        let (inode_table, inode_table_high) = words(properties.inode_table);
        let (free_blocks, free_blocks_high) = halves(properties.free_blocks);
        // Kiln uses the inodes of a group in order, so those that are free were never used.
        let (free_inodes, free_inodes_high) = halves(properties.free_inodes);
        let (directories, directories_high) = halves(properties.directories);
        let (block_bitmap_checksum, block_bitmap_checksum_high) =
            halves(properties.block_bitmap_checksum);
        let (inode_bitmap_checksum, inode_bitmap_checksum_high) =
            halves(properties.inode_bitmap_checksum);
        let mut descriptor = Self {
            block_bitmap,
            inode_bitmap,
            inode_table,
            free_blocks,
            free_inodes,
            directories,
            flags: U16::new(properties.flags),
            exclude_bitmap: U32::ZERO,
            block_bitmap_checksum,
            inode_bitmap_checksum,
            unused_inodes: free_inodes,
            checksum: U16::ZERO,
            block_bitmap_high,
            inode_bitmap_high,
            inode_table_high,
            free_blocks_high,
            free_inodes_high,
            directories_high,
            unused_inodes_high: free_inodes_high,
            exclude_bitmap_high: U32::ZERO,
            block_bitmap_checksum_high,
            inode_bitmap_checksum_high,
            reserved: U32::ZERO,
        };
        let checksum = continue_crc32c(
            continue_crc32c(seed, &group.to_le_bytes()),
            descriptor.as_bytes(),
        );
        descriptor.checksum = halves(checksum).0;
        descriptor
    }
}
