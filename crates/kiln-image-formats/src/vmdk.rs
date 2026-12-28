//! VMDK, the format of `VMware`.
//!
//! The specification is "Virtual Disk Format 5.0" of `VMware`. A descriptor, which is a text, lists
//! the extents of the disk: consecutive ranges of sectors, usually in a file each. An extent is
//! flat, which means raw, or sparse. A sparse extent consists of grains, and a table with two
//! levels contains the location of each grain. An image with a single sparse extent contains its
//! descriptor.

mod descriptor;
mod sparse;

use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;

use descriptor::{Descriptor, Extent, ExtentKind};
use kiln_units::ByteSize;
use sparse::SparseExtent;

use crate::image_map::{ImageMap, SECTOR_SIZE};
use crate::map_builder::MapBuilder;
use crate::references::{FileSet, shown};
use crate::source_file::SourceFile;
use crate::{FormatError, ImageFormat, ImageOutline, Unsupported};

/// The maximum size of all tables of an image. They then describe 8 TiB in grains of 64 KiB.
const MAX_TABLES_SIZE: u64 = 512 << 20;

/// The parts of an image that its first file contains.
enum Contents<'image> {
    /// The only extent, with its descriptor.
    Sparse(Box<SparseExtent<'image>>),
    /// Only the descriptor. The extents are in other files.
    Descriptor(Descriptor),
}

/// Returns whether a file starts like an extent or a descriptor of a VMDK image.
pub(crate) fn has_signature(file: &File) -> bool {
    SourceFile::new(file, 0).is_ok_and(|file| {
        sparse::has_signature(&file).unwrap_or(false)
            || descriptor::has_signature(&file).unwrap_or(false)
    })
}

/// Reads the properties of an image from its first file.
pub(crate) fn outline(image: &File) -> Result<ImageOutline, FormatError> {
    let (sector_count, grain_size, references) = match Contents::read(image)? {
        Contents::Sparse(extent) => (extent.sector_count(), Some(extent.grain_size()), Vec::new()),
        Contents::Descriptor(descriptor) => {
            let names = descriptor.extents.iter().filter_map(|extent| {
                let name = extent.kind.file_name()?;
                Some(shown(OsStr::from_bytes(name)))
            });
            (descriptor.sector_count()?, None, names.collect())
        }
    };
    let size = sector_count
        .checked_mul(SECTOR_SIZE)
        .ok_or(FormatError::TooLarge)?;
    Ok(ImageOutline {
        size: ByteSize::from_bytes(size),
        cluster_size: grain_size.map(ByteSize::from_bytes),
        references,
    })
}

/// Reads the map of an image.
pub(crate) fn read(image: &File, files: &mut FileSet<'_>) -> Result<ImageMap, FormatError> {
    let mut map = MapBuilder::default();
    let mut tables_left = MAX_TABLES_SIZE;
    match Contents::read(image)? {
        Contents::Sparse(extent) => {
            extent.add_to(&mut map, extent.sector_count(), &mut tables_left)?;
        }
        Contents::Descriptor(descriptor) => {
            for extent in &descriptor.extents {
                add_extent(extent, files, &mut map, &mut tables_left)?;
            }
        }
    }
    let sector_count = map.sector_count();
    // The size of the disk in bytes must be a number too.
    if sector_count.checked_mul(SECTOR_SIZE).is_none() {
        return Err(FormatError::TooLarge);
    }
    map.finish(sector_count, None)
}

impl<'image> Contents<'image> {
    /// Reads the header or the descriptor.
    fn read(image: &'image File) -> Result<Self, FormatError> {
        let image = SourceFile::new(image, 0)?;
        if !sparse::has_signature(&image)? {
            return if descriptor::has_signature(&image)? {
                let descriptor = Descriptor::read(&image, 0, image.size)?;
                Ok(Self::Descriptor(descriptor))
            } else {
                Err(image.other_format(ImageFormat::Vmdk))
            };
        }
        let extent = SparseExtent::read(image)?;
        let Some((position, size)) = extent.descriptor_range() else {
            return Err(Unsupported::SingleExtent.into());
        };
        // The descriptor contains the name of the file at its creation, which has no meaning.
        let descriptor = Descriptor::read(&image, position, size)?;
        let is_embedded = matches!(
            descriptor.extents.as_slice(),
            [Extent {
                kind: ExtentKind::Sparse { .. },
                ..
            }]
        );
        if !is_embedded {
            return Err(FormatError::InvalidField {
                field: "number of extents",
                value: u64::try_from(descriptor.extents.len()).unwrap_or(u64::MAX),
            });
        }
        Ok(Self::Sparse(Box::new(extent)))
    }
}

/// Adds the sectors of an extent to the map.
fn add_extent(
    extent: &Extent,
    files: &mut FileSet<'_>,
    map: &mut MapBuilder,
    tables_left: &mut u64,
) -> Result<(), FormatError> {
    let (name, added) = match &extent.kind {
        ExtentKind::Zero => return map.push_zeros(extent.sector_count),
        ExtentKind::Flat { name, first_sector } => {
            let file = files.take(name)?;
            let added = add_flat(extent.sector_count, &file, *first_sector, map);
            (name, added)
        }
        ExtentKind::Sparse { name } => {
            let sparse = SparseExtent::read(files.take(name)?);
            let added =
                sparse.and_then(|sparse| sparse.add_to(map, extent.sector_count, tables_left));
            (name, added)
        }
    };
    added.map_err(|error| FormatError::InReferencedFile {
        name: shown(OsStr::from_bytes(name)),
        source: Box::new(error),
    })
}

/// Adds the sectors of a flat extent, which the file contains completely.
fn add_flat(
    sector_count: u64,
    file: &SourceFile<'_>,
    first_sector: u64,
    map: &mut MapBuilder,
) -> Result<(), FormatError> {
    let position = first_sector.checked_mul(SECTOR_SIZE);
    let end = first_sector
        .checked_add(sector_count)
        .and_then(|end| end.checked_mul(SECTOR_SIZE));
    let (Some(position), Some(end)) = (position, end) else {
        return Err(FormatError::TooLarge);
    };
    if end > file.size {
        return Err(FormatError::BeyondEnd {
            part: "end of the extent",
            position: end,
            file_size: file.size,
        });
    }
    map.push_data(sector_count, file, position, "extent")
}
