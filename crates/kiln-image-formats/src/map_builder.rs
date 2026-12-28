//! Construction of an [`ImageMap`] from the clusters of an image, in ascending order.

use crate::FormatError;
use crate::block::{Block, Encoding};
use crate::image_map::{ExtentPlace, ImageMap, SECTOR_SIZE};
use crate::source_file::SourceFile;

/// The maximum number of extents of a map, and of all images of a chain. The memory of a map is
/// then limited to 224 MiB. An image with clusters of 64 KiB reaches the limit if 256 GiB of its
/// data are scattered completely.
pub(crate) const MAX_EXTENTS: usize = 1 << 22;

/// The size of a sector, for sizes in memory.
const SECTOR_BYTES: u32 = 512;

/// A map whose end is still missing.
#[derive(Debug, Default)]
pub(crate) struct MapBuilder {
    /// The map until now.
    map: ImageMap,
}

impl MapBuilder {
    /// Adds `count` sectors at the end of the disk. Sectors that continue the last extent become a
    /// part of it.
    fn push(&mut self, count: u64, place: ExtentPlace) -> Result<(), FormatError> {
        if count == 0 {
            return Ok(());
        }
        let start = self.map.sector_count;
        let end = start.checked_add(count).ok_or(FormatError::TooLarge)?;
        self.map.sector_count = end;
        let last = self.map.starts.last().zip(self.map.places.last());
        if last.is_some_and(|(first, last)| continues(*last, start.saturating_sub(*first), place)) {
            return Ok(());
        }
        if self.map.starts.len() >= MAX_EXTENTS {
            return Err(FormatError::TooLarge);
        }
        self.map.starts.push(start);
        self.map.places.push(place);
        Ok(())
    }

    /// Adds sectors that the image does not contain. They are in its backing file, if it has one.
    pub(crate) fn push_missing(&mut self, count: u64) -> Result<(), FormatError> {
        self.push(count, ExtentPlace::Missing)
    }

    /// Adds sectors with zeros.
    pub(crate) fn push_zeros(&mut self, count: u64) -> Result<(), FormatError> {
        self.push(count, ExtentPlace::Zeros)
    }

    /// Adds sectors that are in `file` at `position`. The file can end within them, because
    /// programs do not always write the last cluster completely. The remainder contains zeros.
    ///
    /// # Errors
    ///
    /// Fails if the first sector is beyond the end of the file, which is then probably truncated.
    pub(crate) fn push_data(
        &mut self,
        count: u64,
        file: &SourceFile<'_>,
        position: u64,
        part: &'static str,
    ) -> Result<(), FormatError> {
        if count == 0 {
            return Ok(());
        }
        let available = file.size_from(position, part)?;
        let whole_count = count.min(available / SECTOR_SIZE);
        let place = ExtentPlace::File {
            file: file.index,
            position,
        };
        self.push(whole_count, place)?;
        // A remainder is smaller than a sector.
        let rest = u32::try_from(available % SECTOR_SIZE).unwrap_or(0);
        let mut added = whole_count;
        if whole_count < count && rest > 0 {
            let position = position.saturating_add(whole_count.saturating_mul(SECTOR_SIZE));
            self.push_block(1, file, position, rest, Encoding::Stored)?;
            added = added.saturating_add(1);
        }
        self.push_zeros(count.saturating_sub(added))
    }

    /// Adds the sectors of a block, whose stored form has `size` bytes at `position`. The stored
    /// form ends at the end of the file at the latest.
    ///
    /// # Errors
    ///
    /// Fails if the stored form starts beyond the end of the file.
    pub(crate) fn push_block(
        &mut self,
        count: u32,
        file: &SourceFile<'_>,
        position: u64,
        size: u32,
        encoding: Encoding,
    ) -> Result<(), FormatError> {
        let available = file.size_from(position, "compressed cluster")?;
        let size = u32::try_from(available).map_or(size, |available| available.min(size));
        let index = u32::try_from(self.map.blocks.len()).map_err(|_| FormatError::TooLarge)?;
        let block = Block {
            first_sector: self.map.sector_count,
            position,
            size,
            content_size: count
                .checked_mul(SECTOR_BYTES)
                .ok_or(FormatError::TooLarge)?,
            file: file.index,
            encoding,
        };
        self.push(count.into(), ExtentPlace::Block(index))?;
        self.map.blocks.push(block);
        Ok(())
    }

    /// Returns the map of a disk with `sector_count` sectors. The sectors that the image does not
    /// contain are in `backing`, or contain zeros.
    pub(crate) fn finish(
        mut self,
        sector_count: u64,
        backing: Option<ImageMap>,
    ) -> Result<ImageMap, FormatError> {
        self.truncate(sector_count);
        let backing = backing.unwrap_or_default();
        let ImageMap {
            starts,
            places,
            mut blocks,
            ..
        } = self.map;
        let first_backing_block = u32::try_from(blocks.len()).map_err(|_| FormatError::TooLarge)?;
        let mut merged = Self::default();
        let ends = starts.iter().skip(1).copied().chain([sector_count]);
        for ((start, end), place) in starts.iter().zip(ends).zip(places) {
            if place == ExtentPlace::Missing {
                merged.push_backing(&backing, *start, end, first_backing_block)?;
            } else {
                merged.push(end.saturating_sub(*start), place)?;
            }
        }
        blocks.extend(backing.blocks);
        merged.map.blocks = blocks;
        Ok(merged.map)
    }

    /// Adds the sectors from `start` to `end` of a backing file. Its blocks will be behind
    /// `first_block` other blocks.
    fn push_backing(
        &mut self,
        backing: &ImageMap,
        start: u64,
        end: u64,
        first_block: u32,
    ) -> Result<(), FormatError> {
        let mut index = backing.starts.partition_point(|other| *other <= start);
        index = index.saturating_sub(1);
        let mut next = start;
        while next < end.min(backing.sector_count) {
            let first = backing.starts.get(index).copied().unwrap_or(0);
            let after = backing.starts.get(index.saturating_add(1)).copied();
            let after = after.unwrap_or(backing.sector_count).min(end);
            let place = match backing.places.get(index).copied() {
                Some(ExtentPlace::File { file, position }) => {
                    let offset = next.saturating_sub(first).saturating_mul(SECTOR_SIZE);
                    ExtentPlace::File {
                        file,
                        position: position.saturating_add(offset),
                    }
                }
                Some(ExtentPlace::Block(block)) => {
                    let block = block.checked_add(first_block);
                    ExtentPlace::Block(block.ok_or(FormatError::TooLarge)?)
                }
                Some(ExtentPlace::Missing | ExtentPlace::Zeros) | None => ExtentPlace::Zeros,
            };
            self.push(after.saturating_sub(next), place)?;
            next = after;
            index = index.saturating_add(1);
        }
        self.push_zeros(end.saturating_sub(next))
    }

    /// Removes the sectors beyond the end of the disk, or adds missing sectors until its end.
    fn truncate(&mut self, sector_count: u64) {
        let ImageMap {
            starts,
            places,
            blocks,
            sector_count: current,
        } = &mut self.map;
        if *current < sector_count && places.last() != Some(&ExtentPlace::Missing) {
            starts.push(*current);
            places.push(ExtentPlace::Missing);
        }
        let count = starts.partition_point(|start| *start < sector_count);
        starts.truncate(count);
        places.truncate(count);
        // The last cluster can extend beyond the end.
        for block in blocks.iter_mut().rev() {
            let sectors_left = sector_count.saturating_sub(block.first_sector);
            let left = sectors_left.saturating_mul(SECTOR_SIZE);
            if left >= block.content_size.into() {
                break;
            }
            block.content_size = u32::try_from(left).unwrap_or(0);
        }
        *current = sector_count;
    }

    /// Returns the number of extents until now.
    pub(crate) fn extent_count(&self) -> usize {
        self.map.starts.len()
    }

    /// Returns the number of sectors until now.
    pub(crate) fn sector_count(&self) -> u64 {
        self.map.sector_count
    }
}

/// Returns whether a place continues the extent at `last`, whose first sector is `offset` sectors
/// before it.
fn continues(last: ExtentPlace, offset: u64, place: ExtentPlace) -> bool {
    match (last, place) {
        (
            ExtentPlace::File { file, position },
            ExtentPlace::File {
                file: next_file,
                position: next_position,
            },
        ) => {
            let expected = offset
                .checked_mul(SECTOR_SIZE)
                .and_then(|offset| position.checked_add(offset));
            file == next_file && expected == Some(next_position)
        }
        (last, place) => last == place,
    }
}
