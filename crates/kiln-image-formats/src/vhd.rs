//! VHD, the format of Virtual PC, Hyper-V before 2012 and Azure.
//!
//! The specification is Microsoft's "Virtual Hard Disk Image Format Specification". A footer at the
//! end of the file describes the disk. A fixed disk is a raw disk followed by the footer. A dynamic
//! disk consists of blocks, and a table contains the location of each block. A bitmap in front of
//! each block shows which of its sectors were written.

use std::fs::File;
use std::iter;

use kiln_units::ByteSize;
use zerocopy::big_endian::{U32, U64};
use zerocopy::{FromBytes, FromZeros, Immutable, IntoBytes, KnownLayout};

use crate::image_map::{ImageMap, SECTOR_SIZE};
use crate::map_builder::MapBuilder;
use crate::source_file::SourceFile;
use crate::{FormatError, ImageFormat, ImageOutline, Unsupported};

/// The first bytes of the footer.
const FOOTER_SIGNATURE: [u8; 8] = *b"conectix";

/// The first bytes of the header of a dynamic disk.
const HEADER_SIGNATURE: [u8; 8] = *b"cxsparse";

/// The version of the footer and of the header: 1.0.
const VERSION: u32 = 0x0001_0000;

/// The table entry of a block that the image does not contain.
const UNUSED: u32 = u32::MAX;

/// The largest block size. Usual sizes are 2 MiB and 512 KiB.
const MAX_BLOCK_SIZE: u32 = 256 << 20;

/// The maximum number of blocks. The format permits disks of 2040 GiB, which need this number of
/// blocks of 512 KiB.
const MAX_BLOCKS: u64 = 4 << 20;

/// The maximum size of the bitmaps of all blocks, which limits the time to read them.
const MAX_BITMAPS_SIZE: u64 = 512 << 20;

/// The kinds of disks.
mod kind {
    /// A raw disk with a footer.
    pub(super) const FIXED: u32 = 2;
    /// A disk with a table of blocks.
    pub(super) const DYNAMIC: u32 = 3;
    /// Such a disk whose missing sectors are in another image.
    pub(super) const DIFFERENCING: u32 = 4;
}

/// The last 512 bytes of an image.
#[derive(FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct Footer {
    /// See [`FOOTER_SIGNATURE`].
    signature: [u8; 8],
    /// Flags without a meaning for a reader.
    features: U32,
    /// See [`VERSION`].
    version: U32,
    /// The position of the header of a dynamic disk.
    header_position: U64,
    /// The time of the creation, and the program and the system that created the image.
    origin: [U32; 4],
    /// The size of the disk at its creation.
    original_size: U64,
    /// The size of the disk in bytes.
    size: U64,
    /// The cylinders, heads and sectors, which can describe a smaller disk.
    geometry: U32,
    /// See [`kind`].
    kind: U32,
    /// See [`checksum`].
    checksum: U32,
    /// The ID of the disk, a flag for a saved state, and unused bytes.
    rest: [u8; 444],
}

/// The header of a dynamic disk.
#[derive(FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct DynamicHeader {
    /// See [`HEADER_SIGNATURE`].
    signature: [u8; 8],
    /// Unused.
    next_header: U64,
    /// The position of the table of blocks.
    table_position: U64,
    /// See [`VERSION`].
    version: U32,
    /// The number of entries of the table.
    block_count: U32,
    /// The size of a block without its bitmap.
    block_size: U32,
    /// See [`checksum`].
    checksum: U32,
    /// The names of the parent, and unused bytes.
    rest: [u8; 984],
}

/// Returns whether a file ends with the signature of a VHD image.
pub(crate) fn has_signature(file: &File) -> bool {
    let footer = SourceFile::new(file, 0).and_then(|file| read_footer(&file));
    matches!(footer, Ok(Some(_)))
}

/// Reads the footer and the header of an image.
pub(crate) fn outline(image: &File) -> Result<ImageOutline, FormatError> {
    let image = SourceFile::new(image, 0)?;
    let footer = checked_footer(&image)?;
    let cluster_size = match footer.kind.get() {
        kind::FIXED => None,
        _ => Some(read_header(&image, &footer)?.block_size.get()),
    };
    Ok(ImageOutline {
        size: ByteSize::from_bytes(footer.size.get()),
        cluster_size: cluster_size.map(|size| ByteSize::from_bytes(size.into())),
        references: Vec::new(),
    })
}

/// Reads the map of an image.
pub(crate) fn read(image: &File) -> Result<ImageMap, FormatError> {
    let image = SourceFile::new(image, 0)?;
    let footer = checked_footer(&image)?;
    let sector_count = footer.size.get() / SECTOR_SIZE;
    let mut map = MapBuilder::default();
    if footer.kind.get() == kind::FIXED {
        let available = image.size.saturating_sub(footer_size());
        if footer.size.get() > available {
            return Err(FormatError::InvalidField {
                field: "size of the disk",
                value: footer.size.get(),
            });
        }
        map.push_data(sector_count, &image, 0, "content")?;
    } else {
        let header = read_header(&image, &footer)?;
        read_blocks(&image, &header, sector_count, &mut map)?;
    }
    map.finish(sector_count, None)
}

/// Returns the size of the footer in the file.
fn footer_size() -> u64 {
    // The size is that of a sector.
    SECTOR_SIZE
}

/// Reads the footer, if the file has one. The function checks only its signature.
fn read_footer(image: &SourceFile<'_>) -> Result<Option<Footer>, FormatError> {
    let Some(position) = image.size.checked_sub(footer_size()) else {
        return Ok(None);
    };
    let footer: Footer = image.read(position, "footer")?;
    Ok((footer.signature == FOOTER_SIGNATURE).then_some(footer))
}

/// Reads the footer, and checks all fields that matter to a reader.
fn checked_footer(image: &SourceFile<'_>) -> Result<Footer, FormatError> {
    let footer = read_footer(image)?.ok_or_else(|| image.other_format(ImageFormat::Vhd))?;
    check_checksum(footer.as_bytes(), footer.checksum.get(), "footer")?;
    if footer.version.get() != VERSION {
        return Err(Unsupported::Version(footer.version.get()).into());
    }
    if !footer.size.get().is_multiple_of(SECTOR_SIZE) {
        return Err(FormatError::InvalidField {
            field: "size of the disk",
            value: footer.size.get(),
        });
    }
    match footer.kind.get() {
        kind::FIXED | kind::DYNAMIC => Ok(footer),
        kind::DIFFERENCING => Err(Unsupported::Differencing.into()),
        kind => Err(FormatError::InvalidField {
            field: "disk type",
            value: kind.into(),
        }),
    }
}

/// Reads the header of a dynamic disk, and checks all fields that matter to a reader.
fn read_header(image: &SourceFile<'_>, footer: &Footer) -> Result<DynamicHeader, FormatError> {
    let header: DynamicHeader = image.read(footer.header_position.get(), "header")?;
    if header.signature != HEADER_SIGNATURE {
        return Err(FormatError::InvalidField {
            field: "position of the header",
            value: footer.header_position.get(),
        });
    }
    check_checksum(header.as_bytes(), header.checksum.get(), "header")?;
    if header.version.get() != VERSION {
        return Err(Unsupported::Version(header.version.get()).into());
    }
    let block_size = header.block_size.get();
    let is_valid = block_size.is_power_of_two()
        && u64::from(block_size) >= SECTOR_SIZE
        && block_size <= MAX_BLOCK_SIZE;
    if !is_valid {
        return Err(FormatError::InvalidField {
            field: "block size",
            value: block_size.into(),
        });
    }
    Ok(header)
}

/// Checks a checksum: the complement of the sum of all bytes except those of the checksum itself.
fn check_checksum(bytes: &[u8], expected: u32, part: &'static str) -> Result<(), FormatError> {
    if checksum(bytes, expected) == expected {
        Ok(())
    } else {
        Err(FormatError::WrongChecksum { part })
    }
}

/// Returns the checksum of a structure that contains the checksum `current`.
pub(crate) fn checksum(bytes: &[u8], current: u32) -> u32 {
    let sum = |bytes: &[u8]| {
        let numbers = bytes.iter().map(|byte| u32::from(*byte));
        numbers.fold(0_u32, u32::wrapping_add)
    };
    !sum(bytes).wrapping_sub(sum(&current.to_be_bytes()))
}

/// Adds all blocks to the map.
fn read_blocks(
    image: &SourceFile<'_>,
    header: &DynamicHeader,
    sector_count: u64,
    map: &mut MapBuilder,
) -> Result<(), FormatError> {
    let sectors_per_block = u64::from(header.block_size.get()) / SECTOR_SIZE;
    let count = sector_count.div_ceil(sectors_per_block);
    if count > MAX_BLOCKS {
        return Err(FormatError::TooLarge);
    }
    if count > header.block_count.get().into() {
        return Err(FormatError::InvalidField {
            field: "number of blocks",
            value: header.block_count.get().into(),
        });
    }
    // One bit for each sector, in whole sectors.
    let bitmap_size = sectors_per_block.div_ceil(8).next_multiple_of(SECTOR_SIZE);
    // Both limits are much smaller than the address space.
    let mut bitmap = vec![0; usize::try_from(bitmap_size).unwrap_or(0)];
    let mut table = vec![U32::new_zeroed(); usize::try_from(count).unwrap_or(0)];
    image.read_array(header.table_position.get(), &mut table, "table of blocks")?;
    let mut bitmaps_left = MAX_BITMAPS_SIZE;
    for entry in table {
        let entry = entry.get();
        if entry == UNUSED {
            map.push_zeros(sectors_per_block)?;
            continue;
        }
        bitmaps_left = bitmaps_left
            .checked_sub(bitmap_size)
            .ok_or(FormatError::TooLarge)?;
        // 32 bits plus 9 bits, and a bitmap of at most 64 KiB.
        let position = u64::from(entry).saturating_mul(SECTOR_SIZE);
        image.read_into(position, &mut bitmap, "bitmap of a block")?;
        let data = position.saturating_add(bitmap_size);
        read_block(image, &bitmap, data, sectors_per_block, map)?;
    }
    Ok(())
}

/// Adds the sectors of a block. Sectors without a bit in the bitmap contain zeros.
fn read_block(
    image: &SourceFile<'_>,
    bitmap: &[u8],
    position: u64,
    sector_count: u64,
    map: &mut MapBuilder,
) -> Result<(), FormatError> {
    let mut start = 0_u64;
    for (is_written, count) in runs(bitmap, sector_count) {
        if is_written {
            let position = position.saturating_add(start.saturating_mul(SECTOR_SIZE));
            map.push_data(count, image, position, "block")?;
        } else {
            map.push_zeros(count)?;
        }
        start = start.saturating_add(count);
    }
    Ok(())
}

/// Splits the first `count` bits of a bitmap into runs of equal bits. Returns the value and the
/// length of each run. The highest bit of a byte is the first one.
///
/// Whole bytes are compared, because the bitmaps of an image can have billions of bits.
fn runs(bitmap: &[u8], count: u64) -> impl Iterator<Item = (bool, u64)> {
    let mut start = 0;
    iter::from_fn(move || {
        if start >= count {
            return None;
        }
        let first = start / 8;
        let mut bytes = (first..).zip(bitmap.iter().skip(usize::try_from(first).ok()?));
        // The bits in front of the run do not matter.
        let mut mask = u8::MAX >> (start % 8);
        let is_set = bitmap_bit(bitmap, start);
        let run = if is_set { u8::MAX } else { 0 };
        let end = bytes.find_map(|(index, byte)| {
            let different = (byte ^ run) & mask;
            mask = u8::MAX;
            let bit = u64::from(different.leading_zeros());
            (different != 0).then(|| index.saturating_mul(8).saturating_add(bit))
        });
        let end = end.map_or(count, |end| end.min(count));
        let length = end.saturating_sub(start);
        start = end;
        Some((is_set, length))
    })
}

/// Returns a bit of a bitmap, or `false` beyond its end.
fn bitmap_bit(bitmap: &[u8], index: u64) -> bool {
    let byte = usize::try_from(index / 8).ok();
    let byte = byte.and_then(|byte| bitmap.get(byte));
    byte.is_some_and(|byte| byte << (index % 8) & 0x80 != 0)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// The writer of the tests uses the same function, so an image cannot show an error in it.
    #[test]
    fn a_checksum_is_the_complement_of_the_sum() {
        assert_eq!(checksum(&[1, 2, 0xff], 0), !0x102);
        let checksum_bytes = 0x0102_0304_u32.to_be_bytes();
        let bytes = [&[1, 2, 0xff], &checksum_bytes[..]].concat();
        assert_eq!(checksum(&bytes, 0x0102_0304), !0x102);
    }

    #[test]
    fn equal_bytes_are_one_run() {
        for (byte, is_set) in [(0, false), (u8::MAX, true)] {
            let bitmap = vec![byte; 1 << 16];
            assert_eq!(
                runs(&bitmap, 1 << 19).collect::<Vec<_>>(),
                [(is_set, 1 << 19)]
            );
            assert_eq!(runs(&bitmap, 3).collect::<Vec<_>>(), [(is_set, 3)]);
        }
    }

    proptest! {
        #[test]
        fn the_runs_have_the_bits_of_the_bitmap(
            bitmap in prop::collection::vec(
                prop_oneof![Just(0), Just(u8::MAX), any::<u8>()],
                1..20,
            ),
            unused in 0_u64..8,
        ) {
            let count = u64::try_from(bitmap.len()).unwrap() * 8 - unused;
            let runs: Vec<_> = runs(&bitmap, count).collect();
            prop_assert!(runs.windows(2).all(|pair| pair[0].0 != pair[1].0));
            let bits = runs.iter().flat_map(|(is_set, length)| (0..*length).map(|_| *is_set));
            let expected = (0..count).map(|index| bitmap_bit(&bitmap, index));
            prop_assert!(bits.eq(expected));
        }
    }
}
