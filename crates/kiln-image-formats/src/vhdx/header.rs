//! The first MiB of a VHDX image: the signature, the headers and the tables of regions.

use std::fs::File;

use zerocopy::little_endian::{U16, U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

use super::ALIGNMENT;
use super::crc32c::crc32c;
use crate::source_file::SourceFile;
use crate::{FormatError, ImageFormat, Unsupported};

/// The first bytes of the file.
const FILE_SIGNATURE: [u8; 8] = *b"vhdxfile";

/// The first bytes of a header.
const HEADER_SIGNATURE: [u8; 4] = *b"head";

/// The first bytes of a table of regions.
const REGIONS_SIGNATURE: [u8; 4] = *b"regi";

/// The positions of the two headers. A program replaces them in turns, so one is always valid.
const HEADER_POSITIONS: [u64; 2] = [64 << 10, 128 << 10];

/// The positions of the two tables of regions, which are equal.
const REGIONS_POSITIONS: [u64; 2] = [192 << 10, 256 << 10];

/// The size of a header with its checksum.
const HEADER_SIZE: usize = 4 << 10;

/// The size of a table of regions.
const REGIONS_SIZE: usize = 64 << 10;

/// The ID of the region with the location of each block (2DC27766-F623-4200-9D64-115E9BFD4A08).
const BLOCKS: [u8; 16] = [
    0x66, 0x77, 0xc2, 0x2d, 0x23, 0xf6, 0x00, 0x42, 0x9d, 0x64, 0x11, 0x5e, 0x9b, 0xfd, 0x4a, 0x08,
];

/// The ID of the region with the properties of the disk (8B7CA206-4790-4B9A-B8FE-575F050F886E).
const METADATA: [u8; 16] = [
    0x06, 0xa2, 0x7c, 0x8b, 0x90, 0x47, 0x9a, 0x4b, 0xb8, 0xfe, 0x57, 0x5f, 0x05, 0x0f, 0x88, 0x6e,
];

/// A header.
#[derive(FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct Header {
    /// See [`HEADER_SIGNATURE`].
    signature: [u8; 4],
    /// The CRC-32C of [`HEADER_SIZE`] bytes, with zeros in place of this field.
    checksum: U32,
    /// The header with the larger number is the current one.
    sequence_number: U64,
    /// The IDs of the last writes to the file and to the disk.
    write_ids: [[u8; 16]; 2],
    /// The ID of the log, or zeros if the log is not in use.
    log_id: [u8; 16],
    /// The version of the log.
    log_version: U16,
    /// The version of the format.
    version: U16,
    /// The size of the log.
    log_size: U32,
    /// The position of the log.
    log_position: U64,
}

/// The start of a table of regions.
#[derive(FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct RegionsHeader {
    /// See [`REGIONS_SIGNATURE`].
    signature: [u8; 4],
    /// The CRC-32C of [`REGIONS_SIZE`] bytes, with zeros in place of this field.
    checksum: U32,
    /// The number of entries.
    count: U32,
    /// Unused.
    reserved: U32,
}

/// An entry of a table of regions.
#[derive(FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct RegionEntry {
    /// The ID of the region.
    id: [u8; 16],
    /// The position in the file.
    position: U64,
    /// The size.
    size: U32,
    /// Whether a reader that does not know the region has to refuse the image: 0 or 1.
    is_required: U32,
}

/// A part of the file.
#[derive(Clone, Copy, Debug)]
pub(super) struct Region {
    /// The position of the first byte.
    pub(super) position: u64,
    /// The size in bytes.
    pub(super) size: u64,
}

/// The parts of the file that contain no blocks.
#[derive(Debug)]
pub(super) struct Regions {
    /// The table with the location of each block.
    pub(super) blocks: Region,
    /// The properties of the disk.
    pub(super) metadata: Region,
    /// The log.
    log: Region,
}

/// Returns whether a file starts with the signature of a VHDX image.
pub(crate) fn has_signature(file: &File) -> bool {
    let file = SourceFile::new(file, 0);
    let signature = file.and_then(|file| file.read::<[u8; 8]>(0, "signature"));
    signature.is_ok_and(|signature| signature == FILE_SIGNATURE)
}

impl Region {
    /// The first MiB with the headers.
    const HEADERS: Self = Self {
        position: 0,
        size: ALIGNMENT,
    };

    /// Returns whether two parts have a byte in common.
    fn overlaps(self, other: Self) -> bool {
        self.position < other.position.saturating_add(other.size)
            && other.position < self.position.saturating_add(self.size)
    }
}

impl Regions {
    /// Reads the current header and the table of regions.
    ///
    /// # Errors
    ///
    /// Fails if they are invalid, or if the log contains changes.
    pub(super) fn read(image: &SourceFile<'_>) -> Result<Self, FormatError> {
        let signature = image.read::<[u8; 8]>(0, "signature");
        if !signature.is_ok_and(|signature| signature == FILE_SIGNATURE) {
            return Err(image.other_format(ImageFormat::Vhdx));
        }
        let header = current_header(image)?;
        if header.version.get() != 1 {
            return Err(Unsupported::Version(header.version.get().into()).into());
        }
        if header.log_id != [0; 16] && header.log_size.get() > 0 {
            return Err(Unsupported::UsedLog.into());
        }
        let log = Region {
            position: header.log_position.get(),
            size: header.log_size.get().into(),
        };
        let (blocks, metadata) = read_regions(image)?;
        let regions = Self {
            blocks,
            metadata,
            log,
        };
        regions.check()?;
        Ok(regions)
    }

    /// Checks that no part overlaps with another.
    fn check(&self) -> Result<(), FormatError> {
        let Self {
            blocks,
            metadata,
            log,
        } = *self;
        for region in [blocks, metadata] {
            let is_valid = region.position.is_multiple_of(ALIGNMENT)
                && !region.overlaps(Region::HEADERS)
                && !region.overlaps(log);
            if !is_valid {
                return Err(invalid_position(region.position));
            }
        }
        if blocks.overlaps(metadata) {
            return Err(invalid_position(blocks.position));
        }
        Ok(())
    }

    /// Checks that a block does not overlap with the metadata. A guest could otherwise read it.
    pub(super) fn check_block(&self, position: u64, size: u64) -> Result<(), FormatError> {
        let block = Region { position, size };
        let others = [Region::HEADERS, self.log, self.blocks, self.metadata];
        if others.into_iter().any(|other| block.overlaps(other)) {
            return Err(FormatError::InvalidField {
                field: "position of a block",
                value: position,
            });
        }
        Ok(())
    }
}

/// Returns the valid header with the larger sequence number.
fn current_header(image: &SourceFile<'_>) -> Result<Header, FormatError> {
    let mut current: Option<Header> = None;
    for position in HEADER_POSITIONS {
        let bytes = image.read_bytes(position, HEADER_SIZE, "header")?;
        let Some(bytes) = checked(bytes, HEADER_SIGNATURE) else {
            continue;
        };
        let Ok((header, _)) = Header::read_from_prefix(&bytes) else {
            continue;
        };
        let number = header.sequence_number.get();
        if current
            .as_ref()
            .is_none_or(|current| current.sequence_number.get() < number)
        {
            current = Some(header);
        }
    }
    current.ok_or(FormatError::WrongChecksum { part: "header" })
}

/// Returns the table of blocks and the metadata region from the first valid table of regions.
fn read_regions(image: &SourceFile<'_>) -> Result<(Region, Region), FormatError> {
    let part = "table of regions";
    let mut table = None;
    for position in REGIONS_POSITIONS {
        let bytes = image.read_bytes(position, REGIONS_SIZE, part)?;
        table = table.or(checked(bytes, REGIONS_SIGNATURE));
    }
    let table = table.ok_or(FormatError::WrongChecksum { part })?;
    let parsed = RegionsHeader::ref_from_prefix(&table);
    let (header, entries) = parsed.map_err(|_| FormatError::WrongChecksum { part })?;
    let count = header.count.get();
    let entries = usize::try_from(count)
        .ok()
        .and_then(|count| <[RegionEntry]>::ref_from_prefix_with_elems(entries, count).ok());
    let Some((entries, _)) = entries else {
        return Err(FormatError::InvalidField {
            field: "number of regions",
            value: count.into(),
        });
    };
    let (mut blocks, mut metadata) = (None, None);
    for entry in entries {
        let region = Region {
            position: entry.position.get(),
            size: entry.size.get().into(),
        };
        let known = match entry.id {
            BLOCKS => &mut blocks,
            METADATA => &mut metadata,
            _ if entry.is_required.get() & 1 == 0 => continue,
            _ => return Err(Unsupported::UnknownPart("region").into()),
        };
        if known.replace(region).is_some() {
            return Err(invalid_position(region.position));
        }
    }
    let missing = || FormatError::InvalidField {
        field: "number of regions",
        value: count.into(),
    };
    Ok((blocks.ok_or_else(missing)?, metadata.ok_or_else(missing)?))
}

/// Returns a structure with a signature and a checksum, if both are valid.
fn checked(mut bytes: Vec<u8>, signature: [u8; 4]) -> Option<Vec<u8>> {
    let (start, _) = <[U32; 2]>::mut_from_prefix(&mut bytes).ok()?;
    let is_signed = start[0].as_bytes() == signature;
    let expected = std::mem::take(&mut start[1]).get();
    (is_signed && crc32c(&bytes) == expected).then_some(bytes)
}

/// Returns the error for a region at this position.
fn invalid_position(position: u64) -> FormatError {
    FormatError::InvalidField {
        field: "position of a region",
        value: position,
    }
}
