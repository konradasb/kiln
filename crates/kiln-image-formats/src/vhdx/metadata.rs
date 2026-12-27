//! The properties of the disk in a VHDX image.

use zerocopy::little_endian::{U16, U32, U64};
use zerocopy::{FromBytes, FromZeros, Immutable, IntoBytes, KnownLayout};

use super::header::Region;
use crate::image_map::SECTOR_SIZE;
use crate::source_file::SourceFile;
use crate::{FormatError, Unsupported};

/// The first bytes of the table of items.
const SIGNATURE: [u8; 8] = *b"metadata";

/// The maximum number of items, which fill 64 KiB with their table.
const MAX_ITEMS: u16 = 2047;

/// The largest disk of the format: 64 TiB.
const MAX_SIZE: u64 = 64 << 40;

/// The IDs of the items that matter to a reader, and of the other items that every image has.
mod item {
    /// The block size and flags (CAA16737-FA36-4D43-B3B6-33F0AA44E76B).
    pub(super) const FILE_PARAMETERS: [u8; 16] = [
        0x37, 0x67, 0xa1, 0xca, 0x36, 0xfa, 0x43, 0x4d, 0xb3, 0xb6, 0x33, 0xf0, 0xaa, 0x44, 0xe7,
        0x6b,
    ];
    /// The size of the disk (2FA54224-CD1B-4876-B211-5DBED83BF4B8).
    pub(super) const DISK_SIZE: [u8; 16] = [
        0x24, 0x42, 0xa5, 0x2f, 0x1b, 0xcd, 0x76, 0x48, 0xb2, 0x11, 0x5d, 0xbe, 0xd8, 0x3b, 0xf4,
        0xb8,
    ];
    /// The logical sector size (8141BF1D-A96F-4709-BA47-F233A8FAAB5F).
    pub(super) const LOGICAL_SECTOR_SIZE: [u8; 16] = [
        0x1d, 0xbf, 0x41, 0x81, 0x6f, 0xa9, 0x09, 0x47, 0xba, 0x47, 0xf2, 0x33, 0xa8, 0xfa, 0xab,
        0x5f,
    ];
    /// The physical sector size (CDA348C7-445D-4471-9CC9-E9885251C556).
    pub(super) const PHYSICAL_SECTOR_SIZE: [u8; 16] = [
        0xc7, 0x48, 0xa3, 0xcd, 0x5d, 0x44, 0x71, 0x44, 0x9c, 0xc9, 0xe9, 0x88, 0x52, 0x51, 0xc5,
        0x56,
    ];
    /// The ID of the disk (BECA12AB-B2E6-4523-93EF-C309E000C746).
    pub(super) const DISK_ID: [u8; 16] = [
        0xab, 0x12, 0xca, 0xbe, 0xe6, 0xb2, 0x23, 0x45, 0x93, 0xef, 0xc3, 0x09, 0xe0, 0x00, 0xc7,
        0x46,
    ];
    /// The location of the parent (A8D35F2D-B30B-454D-ABF7-D3D84834AB0C).
    pub(super) const PARENT: [u8; 16] = [
        0x2d, 0x5f, 0xd3, 0xa8, 0x0b, 0xb3, 0x4d, 0x45, 0xab, 0xf7, 0xd3, 0xd8, 0x48, 0x34, 0xab,
        0x0c,
    ];
}

/// The start of the table of items.
#[derive(FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct ItemsHeader {
    /// See [`SIGNATURE`].
    signature: [u8; 8],
    /// Unused.
    reserved: U16,
    /// The number of items.
    count: U16,
    /// Unused.
    rest: [u8; 20],
}

/// An entry of the table of items.
#[derive(Clone, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct ItemEntry {
    /// The ID of the item.
    id: [u8; 16],
    /// The position in the region.
    position: U32,
    /// The size.
    size: U32,
    /// See [`IS_REQUIRED`].
    flags: U32,
    /// Unused.
    reserved: U32,
}

/// The flag of an item that a reader must know.
const IS_REQUIRED: u32 = 1 << 2;

/// The item [`item::FILE_PARAMETERS`].
#[derive(FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct FileParameters {
    /// The size of a block in bytes.
    block_size: U32,
    /// See [`HAS_PARENT`].
    flags: U32,
}

/// The flag of a disk whose missing blocks are in another image.
const HAS_PARENT: u32 = 1 << 1;

/// The properties that matter to a reader.
#[derive(Debug)]
pub(super) struct Properties {
    /// The size of a block in bytes: a power of two from 1 MiB to 256 MiB.
    pub(super) block_size: u64,
    /// The size of the disk in bytes, a multiple of the sector size.
    pub(super) size: u64,
}

impl Properties {
    /// Reads and checks the items in the region.
    pub(super) fn read(image: &SourceFile<'_>, region: Region) -> Result<Self, FormatError> {
        let items = Items::read(image, region)?;
        let parameters: FileParameters = items.item(item::FILE_PARAMETERS)?;
        if parameters.flags.get() & HAS_PARENT != 0 {
            return Err(Unsupported::Differencing.into());
        }
        let block_size = parameters.block_size.get();
        if !block_size.is_power_of_two() || !(1 << 20..=256 << 20).contains(&block_size) {
            return Err(FormatError::InvalidField {
                field: "block size",
                value: block_size.into(),
            });
        }
        let sector_size = items.item::<U32>(item::LOGICAL_SECTOR_SIZE)?.get();
        if u64::from(sector_size) != SECTOR_SIZE {
            return Err(Unsupported::SectorSize(sector_size).into());
        }
        let size = items.item::<U64>(item::DISK_SIZE)?.get();
        if !size.is_multiple_of(SECTOR_SIZE) || size > MAX_SIZE {
            return Err(FormatError::InvalidField {
                field: "size of the disk",
                value: size,
            });
        }
        Ok(Self {
            block_size: block_size.into(),
            size,
        })
    }
}

/// The table of items.
struct Items<'image> {
    /// The image.
    image: &'image SourceFile<'image>,
    /// The region with the table and the items.
    region: Region,
    /// The entries.
    entries: Vec<ItemEntry>,
}

impl<'image> Items<'image> {
    /// Reads the table, and checks that no item needs an unknown feature.
    fn read(image: &'image SourceFile<'image>, region: Region) -> Result<Self, FormatError> {
        let header: ItemsHeader = image.read(region.position, "metadata")?;
        if header.signature != SIGNATURE {
            return Err(FormatError::InvalidField {
                field: "position of the metadata",
                value: region.position,
            });
        }
        let count = header.count.get();
        if count > MAX_ITEMS {
            return Err(FormatError::InvalidField {
                field: "number of metadata items",
                value: count.into(),
            });
        }
        let mut entries = vec![ItemEntry::new_zeroed(); count.into()];
        // The table follows the header of 32 bytes.
        let position = region.position.saturating_add(32);
        image.read_array(position, &mut entries, "metadata")?;
        for entry in &entries {
            let is_known = [
                item::FILE_PARAMETERS,
                item::DISK_SIZE,
                item::LOGICAL_SECTOR_SIZE,
                item::PHYSICAL_SECTOR_SIZE,
                item::DISK_ID,
                item::PARENT,
            ]
            .contains(&entry.id);
            if !is_known && entry.flags.get() & IS_REQUIRED != 0 {
                return Err(Unsupported::UnknownPart("metadata item").into());
            }
        }
        Ok(Self {
            image,
            region,
            entries,
        })
    }

    /// Reads the item with this ID.
    fn item<T: FromBytes + IntoBytes>(&self, id: [u8; 16]) -> Result<T, FormatError> {
        let Some(entry) = self.entries.iter().find(|entry| entry.id == id) else {
            return Err(FormatError::InvalidField {
                field: "number of metadata items",
                value: u64::try_from(self.entries.len()).unwrap_or(u64::MAX),
            });
        };
        let offset = u64::from(entry.position.get());
        let end = offset.saturating_add(entry.size.get().into());
        let has_size = usize::try_from(entry.size.get()).is_ok_and(|size| size == size_of::<T>());
        if !has_size || end > self.region.size {
            return Err(FormatError::InvalidField {
                field: "position of a metadata item",
                value: offset,
            });
        }
        let position = self.region.position.saturating_add(offset);
        self.image.read(position, "metadata")
    }
}
