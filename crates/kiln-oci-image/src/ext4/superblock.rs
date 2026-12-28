//! The superblock, which describes the whole filesystem.

use kiln_crc32c::continue_crc32c;
use zerocopy::little_endian::{U16, U32, U64};
use zerocopy::{FromZeros, Immutable, IntoBytes};

use super::extent_tree::ROOT_SIZE;
use super::geometry::{BLOCKS_PER_GROUP, DESCRIPTOR_SIZE, Geometry};
use super::inode::{EXTRA_SIZE, words};
use super::{INODE_SIZE, inode_numbering};

/// The position of the superblock in the first block. The space before it is for a boot loader.
pub(super) const OFFSET: u64 = 1024;

/// The magic number.
const MAGIC: u16 = 0xef53;

/// Features that a kernel may ignore: a journal, extended attributes, and indexes of directories.
const COMPATIBLE_FEATURES: u32 = 0x4 | 0x8 | 0x20;

/// Features that a kernel must know: file types in directories, extents, positions with 64 bits,
/// and bitmaps at any position.
const INCOMPATIBLE_FEATURES: u32 = 0x2 | 0x40 | 0x80 | 0x200;

/// Features that a kernel must know before it writes: few copies of the superblock, files over
/// 2 GiB, files over 2 TiB, directories with more than 65,000 subdirectories, large inodes, and
/// checksums.
const READ_ONLY_FEATURES: u32 = 0x1 | 0x2 | 0x8 | 0x20 | 0x40 | 0x400;

/// Mount options that are on by default: extended attributes and access control lists.
const DEFAULT_MOUNT_OPTIONS: u32 = 0x4 | 0x8;

/// Flag: the hash of a name treats its bytes as signed.
const HASH_IS_SIGNED: u32 = 0x1;

/// The number of groups in a flexible group, as a power of two. `mke2fs` has the same value.
const FLEXIBLE_GROUP_EXPONENT: u8 = 4;

/// The properties of a filesystem.
#[derive(Clone, Copy, Debug)]
pub(super) struct FilesystemProperties {
    /// The division of the disk.
    pub(super) geometry: Geometry,
    /// The number of free blocks.
    pub(super) free_blocks: u64,
    /// The number of free inodes.
    pub(super) free_inodes: u32,
    /// The number of blocks that the structures of the filesystem occupy.
    pub(super) overhead: u32,
    /// The UUID.
    pub(super) uuid: [u8; 16],
    /// Random numbers for the hash of names.
    pub(super) hash_seed: [u8; 16],
    /// The location of the journal, a copy of the fields in its inode.
    pub(super) journal_location: [u8; ROOT_SIZE],
    /// The size of the journal, in bytes.
    pub(super) journal_size: u32,
}

/// The format of the superblock on the disk.
#[derive(FromZeros, Immutable, IntoBytes)]
#[repr(C)]
pub(super) struct Superblock {
    /// The number of inodes.
    inodes: U32,
    /// The low bits of the number of blocks.
    blocks_low: U32,
    /// The low bits of the number of blocks that only the superuser can use.
    reserved_blocks_low: U32,
    /// The low bits of the number of free blocks.
    free_blocks_low: U32,
    /// The number of free inodes.
    free_inodes: U32,
    /// The block of the first group.
    first_block: U32,
    /// The size of a block, as a power of two multiplied by 1024.
    block_size_exponent: U32,
    /// The size of a cluster, which is a block.
    cluster_size_exponent: U32,
    /// The number of blocks in a group.
    blocks_per_group: U32,
    /// The number of clusters in a group.
    clusters_per_group: U32,
    /// The number of inodes in a group.
    inodes_per_group: U32,
    /// The time of the last mount.
    mounted: U32,
    /// The time of the last write.
    written: U32,
    /// The number of mounts since the last check.
    mounts: U16,
    /// The number of mounts between two checks. The value -1 turns the checks off.
    max_mounts: U16,
    /// The magic number.
    magic: U16,
    /// The state: 1 after a proper unmount.
    state: U16,
    /// The reaction to errors: 1 to continue.
    errors: U16,
    /// The low part of the version.
    minor_revision: U16,
    /// The time of the last check.
    checked: U32,
    /// The time between two checks.
    check_interval: U32,
    /// The operating system that created the filesystem: 0 for Linux.
    creator: U32,
    /// The version.
    revision: U32,
    /// The user of the reserved blocks.
    reserved_user: U16,
    /// The group of the reserved blocks.
    reserved_group: U16,
    /// The first inode for files.
    first_inode: U32,
    /// The size of an inode.
    inode_size: U16,
    /// The group of this copy.
    group: U16,
    /// The features that a kernel may ignore.
    compatible_features: U32,
    /// The features that a kernel must know.
    incompatible_features: U32,
    /// The features that a kernel must know before it writes.
    read_only_features: U32,
    /// The UUID.
    uuid: [u8; 16],
    /// The name of the volume.
    name: [u8; 16],
    /// The directory of the last mount.
    last_mount: [u8; 64],
    /// An obsolete field.
    compression: U32,
    /// The number of blocks to read ahead for files and directories.
    preallocation: [u8; 2],
    /// The number of descriptor blocks for a later growth.
    reserved_descriptors: U16,
    /// The UUID of an external journal.
    journal_uuid: [u8; 16],
    /// The inode of the journal.
    journal_inode: U32,
    /// The device of an external journal.
    journal_device: U32,
    /// The first inode that was removed while it was open.
    last_orphan: U32,
    /// Random numbers for the hash of names.
    hash_seed: [u8; 16],
    /// The hash of names in directories that the guest creates: 1 for half of MD4.
    hash_version: u8,
    /// The type of the copy in `journal_location`: 1 for an inode.
    journal_backup_type: u8,
    /// The size of a group descriptor.
    descriptor_size: U16,
    /// The mount options that are on by default.
    default_mount_options: U32,
    /// The first group with descriptors in another format.
    first_meta_group: U32,
    /// The time of the creation.
    created: U32,
    /// The location of the journal.
    journal_location: [u8; ROOT_SIZE],
    /// The high and the low bits of the size of the journal.
    journal_size: [U32; 2],
    /// The high bits of the number of blocks.
    blocks_high: U32,
    /// The high bits of the number of reserved blocks.
    reserved_blocks_high: U32,
    /// The high bits of the number of free blocks.
    free_blocks_high: U32,
    /// The size of additional fields that each inode has.
    min_extra_size: U16,
    /// The size of additional fields that a new inode should have.
    wanted_extra_size: U16,
    /// Flags.
    flags: U32,
    /// Settings for RAID.
    raid_stride: U16,
    /// Settings for a cluster of hosts.
    multiple_mount: [u8; 10],
    /// Settings for RAID.
    raid_stripe_width: U32,
    /// The number of groups in a flexible group, as a power of two.
    flexible_group_exponent: u8,
    /// The algorithm of the checksums: 1 for CRC-32C.
    checksum_type: u8,
    /// Unused bytes.
    reserved_1: U16,
    /// The amount of data written in the life of the filesystem, in KiB.
    lifetime_written: U64,
    /// The fields for snapshots and errors, and further mount options.
    history: [u8; 192],
    /// The inodes with quotas.
    quota_inodes: [U32; 2],
    /// The number of blocks that the structures of the filesystem occupy.
    overhead: U32,
    /// The fields for optional features and unused bytes.
    reserved_2: [u8; 432],
    /// The checksum of the superblock.
    checksum: U32,
}

impl Superblock {
    /// Returns the superblock for the start of a group.
    pub(super) fn new(properties: &FilesystemProperties, group: u32) -> Self {
        const { assert!(size_of::<Self>() == 1024) };
        let geometry = &properties.geometry;
        let mut superblock = Self::new_zeroed();
        superblock.inodes = U32::new(geometry.inodes());
        (superblock.blocks_low, superblock.blocks_high) = words(geometry.blocks());
        (superblock.free_blocks_low, superblock.free_blocks_high) = words(properties.free_blocks);
        superblock.free_inodes = U32::new(properties.free_inodes);
        superblock.block_size_exponent = U32::new(2);
        superblock.cluster_size_exponent = U32::new(2);
        superblock.blocks_per_group = U32::new(BLOCKS_PER_GROUP);
        superblock.clusters_per_group = U32::new(BLOCKS_PER_GROUP);
        superblock.inodes_per_group = U32::new(geometry.inodes_per_group);
        superblock.max_mounts = U16::new(u16::MAX);
        superblock.magic = U16::new(MAGIC);
        superblock.state = U16::new(1);
        superblock.errors = U16::new(1);
        superblock.revision = U32::new(1);
        superblock.first_inode = U32::new(inode_numbering::FIRST_INODE);
        superblock.inode_size = U16::new(INODE_SIZE.try_into().unwrap_or(u16::MAX));
        // The disk has at most 2¹⁶ groups, and only the copies have a number other than zero.
        superblock.group = U16::new(group.try_into().unwrap_or(u16::MAX));
        superblock.compatible_features = U32::new(COMPATIBLE_FEATURES);
        superblock.incompatible_features = U32::new(INCOMPATIBLE_FEATURES);
        superblock.read_only_features = U32::new(READ_ONLY_FEATURES);
        superblock.uuid = properties.uuid;
        superblock.journal_inode = U32::new(inode_numbering::JOURNAL_INODE);
        superblock.hash_seed = properties.hash_seed;
        superblock.hash_version = 1;
        superblock.journal_backup_type = 1;
        superblock.descriptor_size = U16::new(DESCRIPTOR_SIZE.try_into().unwrap_or(u16::MAX));
        superblock.default_mount_options = U32::new(DEFAULT_MOUNT_OPTIONS);
        superblock.journal_location = properties.journal_location;
        superblock.journal_size = [U32::ZERO, U32::new(properties.journal_size)];
        superblock.min_extra_size = U16::new(EXTRA_SIZE);
        superblock.wanted_extra_size = U16::new(EXTRA_SIZE);
        superblock.flags = U32::new(HASH_IS_SIGNED);
        superblock.flexible_group_exponent = FLEXIBLE_GROUP_EXPONENT;
        superblock.checksum_type = 1;
        superblock.overhead = U32::new(properties.overhead);
        let content = superblock.as_bytes().split_last_chunk::<4>();
        let checksum = content.map_or(0, |(content, _)| continue_crc32c(u32::MAX, content));
        superblock.checksum = U32::new(checksum);
        superblock
    }
}
