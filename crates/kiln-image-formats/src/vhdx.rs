//! VHDX, the format of Hyper-V since 2012.
//!
//! The specification is \[MS-VHDX\] of Microsoft. The first MiB of the file contains two copies of a
//! header and of a table of regions. One region contains the properties of the disk, and another the
//! location of each block. The blocks are aligned to 1 MiB.
//!
//! A program that changes the tables first writes the changes to a log. This module does not read
//! the log, and refuses an image whose log is in use.

mod crc32c;
mod header;
mod metadata;

use std::fs::File;

use header::{Region, Regions};
use kiln_units::ByteSize;
use metadata::Properties;
use zerocopy::FromZeros;
use zerocopy::little_endian::U64;

#[cfg(any(test, feature = "writer"))]
pub(crate) use crc32c::crc32c;
pub(crate) use header::has_signature;

use crate::image_map::{ImageMap, SECTOR_SIZE};
use crate::map_builder::MapBuilder;
use crate::source_file::SourceFile;
use crate::{FormatError, ImageOutline};

/// The unit of the position of each region and block.
const ALIGNMENT: u64 = 1 << 20;

/// The size of the disk that one block with bitmaps describes. The table has an entry for such a
/// block behind the entries of all blocks of this part of the disk, also if the image has no
/// bitmaps.
const CHUNK_SIZE: u64 = (1 << 23) * SECTOR_SIZE;

/// The maximum number of blocks. That is enough for a disk of 4 TiB with the smallest blocks, and of
/// 128 TiB with the usual blocks of 32 MiB.
const MAX_BLOCKS: u64 = 4 << 20;

/// The states of a block in the lowest three bits of its table entry.
mod state {
    /// The block was never written.
    pub(super) const NOT_PRESENT: u64 = 0;
    /// The block has no defined content.
    pub(super) const UNDEFINED: u64 = 1;
    /// The block contains zeros.
    pub(super) const ZERO: u64 = 2;
    /// The guest has discarded the block.
    pub(super) const UNMAPPED: u64 = 3;
    /// The block is in the file.
    pub(super) const PRESENT: u64 = 6;
    /// The mask of these bits.
    pub(super) const MASK: u64 = 7;
}

/// The part of a table entry that contains the position of the block, in units of 1 MiB.
const POSITION_MASK: u64 = !(ALIGNMENT - 1);

/// Reads the properties of an image.
pub(crate) fn outline(image: &File) -> Result<ImageOutline, FormatError> {
    let image = SourceFile::new(image, 0)?;
    let regions = Regions::read(&image)?;
    let properties = Properties::read(&image, regions.metadata)?;
    Ok(ImageOutline {
        size: ByteSize::from_bytes(properties.size),
        cluster_size: Some(ByteSize::from_bytes(properties.block_size)),
        references: Vec::new(),
    })
}

/// Reads the map of an image.
pub(crate) fn read(image: &File) -> Result<ImageMap, FormatError> {
    let image = SourceFile::new(image, 0)?;
    let regions = Regions::read(&image)?;
    let properties = Properties::read(&image, regions.metadata)?;
    let table = read_table(&image, regions.blocks, &properties)?;
    let sectors_per_block = properties.block_size / SECTOR_SIZE;
    let mut map = MapBuilder::default();
    // The size of a block is at most that of a chunk.
    let blocks_per_chunk = usize::try_from(CHUNK_SIZE / properties.block_size).unwrap_or(1);
    for chunk in table.chunks(blocks_per_chunk.saturating_add(1)) {
        // The last entry of a chunk describes its bitmaps.
        for entry in chunk.iter().take(blocks_per_chunk) {
            let entry = entry.get();
            match entry & state::MASK {
                state::NOT_PRESENT | state::UNDEFINED | state::ZERO | state::UNMAPPED => {
                    map.push_zeros(sectors_per_block)?;
                }
                state::PRESENT => {
                    let position = entry & POSITION_MASK;
                    regions.check_block(position, properties.block_size)?;
                    map.push_data(sectors_per_block, &image, position, "block")?;
                }
                _ => {
                    return Err(FormatError::InvalidField {
                        field: "state of a block",
                        value: entry,
                    });
                }
            }
        }
    }
    let sector_count = properties.size / SECTOR_SIZE;
    map.finish(sector_count, None)
}

/// Reads the part of the table of blocks that describes the disk.
fn read_table(
    image: &SourceFile<'_>,
    region: Region,
    properties: &Properties,
) -> Result<Vec<U64>, FormatError> {
    let block_count = properties.size.div_ceil(properties.block_size);
    if block_count > MAX_BLOCKS {
        return Err(FormatError::TooLarge);
    }
    let blocks_per_chunk = CHUNK_SIZE / properties.block_size;
    // The table has no entry for the bitmaps of the last chunk.
    let bitmap_count = block_count.saturating_sub(1) / blocks_per_chunk;
    let count = block_count.saturating_add(bitmap_count);
    if count > region.size / 8 {
        return Err(FormatError::InvalidField {
            field: "size of the table of blocks",
            value: region.size,
        });
    }
    // The limit is much smaller than the address space.
    let mut table = vec![U64::new_zeroed(); usize::try_from(count).unwrap_or(0)];
    image.read_array(region.position, &mut table, "table of blocks")?;
    Ok(table)
}
