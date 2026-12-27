//! The location of each sector of a disk in the files of its image.
//!
//! The map is a sorted list of extents. Adjacent clusters share an extent, so the size of the map
//! depends on the fragmentation of the image, and not on the size of the disk.

use std::fs::File;
use std::ops::Range;

use crate::block::Block;
use crate::format::ImageFormat;
use crate::references::{FileSet, ReferencedFile};
use crate::{FormatError, qcow2, vhd, vhdx, vmdk};

/// The size of a sector in bytes.
pub const SECTOR_SIZE: u64 = 512;

/// The maximum number of files of an image, including the image itself.
pub const MAX_FILES: usize = 64;

/// The location of each sector of a disk in the files of its image.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct ImageMap {
    /// The first sector of each extent, in ascending order. The first extent starts at sector 0.
    pub(crate) starts: Vec<u64>,
    /// The location of each extent. It is a separate list, so that a search needs less memory.
    pub(crate) places: Vec<ExtentPlace>,
    /// The blocks that a reader has to decode.
    pub(crate) blocks: Vec<Block>,
    /// The number of sectors of the disk.
    pub(crate) sector_count: u64,
}

/// The location of an extent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExtentPlace {
    /// The image does not contain the extent. A finished map has no such extent.
    Missing,
    /// The extent contains zeros.
    Zeros,
    /// The extent is in a file, byte for byte.
    File {
        /// The index of the file.
        file: u8,
        /// The position of the first sector.
        position: u64,
    },
    /// The extent is in the block with this index.
    Block(u32),
}

/// Consecutive sectors with one location.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Run {
    /// The location of the first sector.
    pub place: Place,
    /// The sector after the last one.
    pub end: u64,
}

/// The location of a sector.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Place {
    /// The sectors contain zeros.
    Zeros,
    /// The sectors are in a file, one after the other.
    File {
        /// The index of the file: 0 for the image, and n for the referenced file n - 1.
        file: usize,
        /// The position of the sector in bytes.
        position: u64,
    },
    /// The sectors are in the block with this index: see [`ImageMap::block`].
    Block(usize),
}

impl ImageMap {
    /// Reads the metadata of an image. `referenced` contains the files that the image may refer to,
    /// for example its backing files.
    ///
    /// # Errors
    ///
    /// Fails if the image is invalid, does not have this format or needs an unsupported feature, or
    /// if `referenced` differs from the files that the image refers to.
    pub fn read(
        format: ImageFormat,
        image: &File,
        referenced: &[ReferencedFile<'_>],
    ) -> Result<Self, FormatError> {
        let mut files = FileSet::new(referenced)?;
        let map = match format {
            ImageFormat::Qcow2 => qcow2::read(image, &mut files)?,
            ImageFormat::Vhd => vhd::read(image)?,
            ImageFormat::Vhdx => vhdx::read(image)?,
            ImageFormat::Vmdk => vmdk::read(image, &mut files)?,
        };
        files.check_all_used()?;
        Ok(map)
    }

    /// Returns the number of sectors of the disk.
    #[must_use]
    pub fn sector_count(&self) -> u64 {
        self.sector_count
    }

    /// Returns the location of the first sector in `sectors`, and the following sectors in the range
    /// with the same location. Sectors beyond the end of the disk contain zeros.
    #[must_use]
    pub fn run(&self, sectors: Range<u64>) -> Run {
        let next = self.starts.partition_point(|start| *start <= sectors.start);
        let Some(index) = next.checked_sub(1) else {
            return Run {
                place: Place::Zeros,
                end: sectors.end,
            };
        };
        let end = self.starts.get(next).copied().unwrap_or(u64::MAX);
        let start = self.starts.get(index).copied().unwrap_or(0);
        let offset = sectors.start.saturating_sub(start);
        let place = match self.places.get(index) {
            Some(ExtentPlace::File { file, position }) => Place::File {
                file: usize::from(*file),
                position: position.saturating_add(offset.saturating_mul(SECTOR_SIZE)),
            },
            Some(ExtentPlace::Block(index)) => {
                // An address has at least 32 bits.
                Place::Block(usize::try_from(*index).unwrap_or(usize::MAX))
            }
            Some(ExtentPlace::Missing | ExtentPlace::Zeros) | None => Place::Zeros,
        };
        Run {
            place,
            end: end.min(sectors.end),
        }
    }

    /// Returns a block of [`Place::Block`].
    #[must_use]
    pub fn block(&self, index: usize) -> Option<&Block> {
        self.blocks.get(index)
    }

    /// Returns whether the image has blocks that a reader has to decode.
    #[must_use]
    pub fn has_blocks(&self) -> bool {
        !self.blocks.is_empty()
    }

    /// Returns the number of extents.
    #[must_use]
    pub fn extent_count(&self) -> usize {
        self.starts.len()
    }
}
