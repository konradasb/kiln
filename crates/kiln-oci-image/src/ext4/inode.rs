//! Inodes, which contain the properties of files.

use kiln_crc32c::continue_crc32c;
use thiserror::Error;
use zerocopy::little_endian::{U16, U32};
use zerocopy::{Immutable, IntoBytes};

use super::BLOCK_SIZE_U64;
use super::attributes::INODE_SPACE;
use super::extent_tree::ROOT_SIZE;
use crate::tar::Timestamp;

/// Type and permissions: a named pipe.
pub(super) const PIPE: u16 = 0o010_000;

/// Type and permissions: a character device.
pub(super) const CHARACTER_DEVICE: u16 = 0o020_000;

/// Type and permissions: a directory.
pub(super) const DIRECTORY: u16 = 0o040_000;

/// Type and permissions: a block device.
pub(super) const BLOCK_DEVICE: u16 = 0o060_000;

/// Type and permissions: a file.
pub(super) const FILE: u16 = 0o100_000;

/// Type and permissions: a symbolic link.
pub(super) const SYMBOLIC_LINK: u16 = 0o120_000;

/// Flag: the content is described by extents.
const USES_EXTENTS: u32 = 0x8_0000;

/// Flag: the directory has an index.
const HAS_INDEX: u32 = 0x1000;

/// The size of the fields after the first 128 bytes.
pub(super) const EXTRA_SIZE: u16 = 32;

/// The latest time that an inode can contain: 10 May 2446.
const MAX_SECONDS: i64 = 0x3_7fff_ffff;

/// The earliest time that an inode can contain: 13 December 1901.
const MIN_SECONDS: i64 = -0x8000_0000;

/// The location of the content of a file.
#[derive(Clone, Copy, Debug)]
pub(super) enum Location {
    /// The file has no content.
    None,
    /// The inode contains the root of a tree of extents.
    Extents([u8; ROOT_SIZE]),
    /// The same for a directory with an index.
    IndexedExtents([u8; ROOT_SIZE]),
    /// The inode contains the content itself, which is the target of a symbolic link.
    Inline([u8; ROOT_SIZE]),
    /// The file is a device.
    Device(DeviceNumber),
}

/// The properties of a file.
#[derive(Clone, Debug)]
pub(super) struct Properties {
    /// The type and the permissions.
    pub(super) mode: u16,
    /// The ID of the user.
    pub(super) user: u32,
    /// The ID of the group.
    pub(super) group: u32,
    /// The number of names.
    pub(super) links: u16,
    /// The size, in bytes.
    pub(super) size: u64,
    /// The number of blocks, including those with the extents and the attributes.
    pub(super) blocks: u64,
    /// The time of the last modification, which is also used for the other times.
    pub(super) modified: Timestamp,
    /// The location of the content.
    pub(super) location: Location,
    /// The block with extended attributes, or zero.
    pub(super) attribute_block: u64,
    /// The extended attributes in the inode.
    pub(super) attributes: [u8; INODE_SPACE],
}

/// The format of an inode on the disk.
#[derive(Immutable, IntoBytes)]
#[repr(C)]
pub(super) struct Inode {
    /// The type and the permissions.
    mode: U16,
    /// The low bits of the ID of the user.
    user_low: U16,
    /// The low bits of the size.
    size_low: U32,
    /// The low bits of the times of the last access, of the last change of the inode, and of the
    /// last modification.
    times: [U32; 3],
    /// The time of the removal.
    removed: U32,
    /// The low bits of the ID of the group.
    group_low: U16,
    /// The number of names.
    links: U16,
    /// The low bits of the number of sectors.
    sectors_low: U32,
    /// The flags.
    flags: U32,
    /// The low bits of a version, which only some network file systems use.
    version: U32,
    /// The location of the content.
    location: [u8; ROOT_SIZE],
    /// A number that changes when an inode is used again.
    generation: U32,
    /// The low bits of the block with extended attributes.
    attribute_block_low: U32,
    /// The high bits of the size.
    size_high: U32,
    /// An obsolete field.
    fragment: U32,
    /// The high bits of the number of sectors.
    sectors_high: U16,
    /// The high bits of the block with extended attributes.
    attribute_block_high: U16,
    /// The high bits of the ID of the user.
    user_high: U16,
    /// The high bits of the ID of the group.
    group_high: U16,
    /// The low bits of the checksum.
    checksum_low: U16,
    /// Unused bytes.
    reserved: U16,
    /// The size of the following fields.
    extra_size: U16,
    /// The high bits of the checksum.
    checksum_high: U16,
    /// The high bits of the times, in the order change, modification and access.
    extra_times: [U32; 3],
    /// The time of the creation, and its high bits.
    created: [U32; 2],
    /// The high bits of the version.
    version_high: U32,
    /// The project, for quotas.
    project: U32,
    /// The extended attributes.
    attributes: [u8; INODE_SPACE],
}

/// Returns the start of the checksums for the parts of a file.
pub(super) fn checksum_seed(filesystem_seed: u32, number: u32) -> u32 {
    let seed = continue_crc32c(filesystem_seed, &number.to_le_bytes());
    // The generation of each inode is zero.
    continue_crc32c(seed, &[0; 4])
}

impl Inode {
    /// Returns an inode. `seed` is the start of its checksum.
    pub(super) fn new(properties: &Properties, seed: u32) -> Self {
        const { assert!(size_of::<Self>() == 256) };
        let (location, flags) = match properties.location {
            Location::None => ([0; ROOT_SIZE], 0),
            Location::Extents(root) => (root, USES_EXTENTS),
            Location::IndexedExtents(root) => (root, USES_EXTENTS | HAS_INDEX),
            Location::Inline(content) => (content, 0),
            Location::Device(number) => (device(number), 0),
        };
        let (user_low, user_high) = halves(properties.user);
        let (group_low, group_high) = halves(properties.group);
        let (size_low, size_high) = words(properties.size);
        let sectors = properties.blocks.saturating_mul(BLOCK_SIZE_U64 / 512);
        let (sectors_low, sectors_high) = words(sectors);
        let (attribute_block_low, attribute_block_high) = words(properties.attribute_block);
        let (time, extra_time) = time(properties.modified);
        let mut inode = Self {
            mode: U16::new(properties.mode),
            user_low,
            size_low,
            times: [time; 3],
            removed: U32::ZERO,
            group_low,
            links: U16::new(properties.links),
            sectors_low,
            flags: U32::new(flags),
            version: U32::ZERO,
            location,
            generation: U32::ZERO,
            attribute_block_low,
            size_high,
            fragment: U32::ZERO,
            sectors_high: halves(sectors_high.get()).0,
            attribute_block_high: halves(attribute_block_high.get()).0,
            user_high,
            group_high,
            checksum_low: U16::ZERO,
            reserved: U16::ZERO,
            extra_size: U16::new(EXTRA_SIZE),
            checksum_high: U16::ZERO,
            extra_times: [extra_time; 3],
            created: [time, extra_time],
            version_high: U32::ZERO,
            project: U32::ZERO,
            attributes: properties.attributes,
        };
        let (low, high) = halves(continue_crc32c(seed, inode.as_bytes()));
        (inode.checksum_low, inode.checksum_high) = (low, high);
        inode
    }
}

/// Divides a number into its low and high 16 bits.
pub(super) fn halves(number: u32) -> (U16, U16) {
    let [low, high]: [U16; 2] = zerocopy::transmute!(number.to_le_bytes());
    (low, high)
}

/// Divides a number into its low and high 32 bits.
pub(super) fn words(number: u64) -> (U32, U32) {
    let [low, high]: [U32; 2] = zerocopy::transmute!(number.to_le_bytes());
    (low, high)
}

/// Returns the two fields for a time: the seconds as a signed number, and the nanoseconds with two
/// more bits for the seconds. The kernel adds these two bits to the signed number.
fn time(time: Timestamp) -> (U32, U32) {
    let seconds = time.seconds.clamp(MIN_SECONDS, MAX_SECONDS);
    let (low, _) = words(seconds.cast_unsigned());
    let signed = i64::from(low.get().cast_signed());
    let (_, epoch) = words(seconds.wrapping_sub(signed).cast_unsigned());
    let nanoseconds = time.nanoseconds.min(999_999_999);
    (low, U32::new(nanoseconds << 2 | epoch.get() & 0b11))
}

/// The number of a device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DeviceNumber {
    /// The major number, which selects a driver. It has up to 12 bits.
    major: u32,
    /// The minor number, which selects a device of the driver. It has up to 20 bits.
    minor: u32,
}

/// The number of a device is too large.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("Linux does not support the device number {major}:{minor}")]
pub struct DeviceNumberError {
    /// The major number.
    major: u32,
    /// The minor number.
    minor: u32,
}

impl DeviceNumber {
    /// Returns the number of a device.
    ///
    /// # Errors
    ///
    /// Fails if Linux does not support such a large number.
    pub(crate) fn new(major: u32, minor: u32) -> Result<Self, DeviceNumberError> {
        if major >= 1 << 12 || minor >= 1 << 20 {
            return Err(DeviceNumberError { major, minor });
        }
        Ok(Self { major, minor })
    }
}

/// Returns the location of a device. Linux has an old format for small numbers, and a new one.
fn device(DeviceNumber { major, minor }: DeviceNumber) -> [u8; ROOT_SIZE] {
    let (position, number) = match (u8::try_from(major), u8::try_from(minor)) {
        (Ok(major), Ok(minor)) => (0, u32::from_le_bytes([minor, major, 0, 0])),
        _ => (1, minor & 0xff | major << 8 | (minor & 0xf_ff00) << 12),
    };
    let mut location = [0; ROOT_SIZE];
    let (words, _) = location.as_chunks_mut::<4>();
    if let Some(word) = words.get_mut(position) {
        *word = number.to_le_bytes();
    }
    location
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the time that Linux reads from the two fields.
    fn decoded((low, extra): (U32, U32)) -> (i64, u32) {
        let seconds = i64::from(low.get().cast_signed()) + (i64::from(extra.get() & 3) << 32);
        (seconds, extra.get() >> 2)
    }

    #[test]
    fn a_time_can_be_after_2038_and_before_1970() {
        for seconds in [
            0,
            1,
            -1,
            1 << 31,
            1 << 32,
            5 << 31,
            MIN_SECONDS,
            MAX_SECONDS,
        ] {
            let timestamp = Timestamp {
                seconds,
                nanoseconds: 123_456_789,
            };
            assert_eq!(decoded(time(timestamp)), (seconds, 123_456_789));
        }
        for (seconds, expected) in [(i64::MAX, MAX_SECONDS), (i64::MIN, MIN_SECONDS)] {
            let timestamp = Timestamp {
                seconds,
                nanoseconds: 0,
            };
            assert_eq!(decoded(time(timestamp)), (expected, 0));
        }
    }

    #[test]
    fn a_device_has_the_format_of_linux() {
        let device = |major, minor| device(DeviceNumber::new(major, minor).unwrap());
        assert_eq!(device(1, 3)[..8], [3, 1, 0, 0, 0, 0, 0, 0]);
        // `makedev(259, 65537)` in the new format.
        assert_eq!(device(259, 0x1_0001)[..8], [0, 0, 0, 0, 1, 3, 1, 0x10]);
    }

    #[test]
    fn a_device_number_that_linux_does_not_support_is_refused() {
        DeviceNumber::new(0xfff, 0xf_ffff).unwrap();
        DeviceNumber::new(0x1000, 0).unwrap_err();
        DeviceNumber::new(0, 0x10_0000).unwrap_err();
    }
}
