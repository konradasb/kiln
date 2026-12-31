//! Sparse extents of a VMDK image.

use zerocopy::little_endian::{U16, U32, U64};
use zerocopy::{FromBytes, FromZeros, Immutable, IntoBytes, KnownLayout};

use crate::block::{Encoding, GRAIN_MARKER_SIZE};
use crate::image_map::SECTOR_SIZE;
use crate::map_builder::MapBuilder;
use crate::source_file::SourceFile;
use crate::{FormatError, ImageFormat, Unsupported};

/// The first bytes of an extent.
const SIGNATURE: [u8; 4] = *b"KDMV";

/// The number of entries of a level 2 table, a *grain table*. The format permits no other value.
const TABLE_LENGTH: u64 = 512;

/// The size of a level 2 table in bytes.
const TABLE_SIZE: u64 = TABLE_LENGTH * 4;

/// The largest grain in sectors: 2 MiB. The usual size is 64 KiB.
const MAX_GRAIN: u64 = 4096;

/// The position of the level 1 table if only the footer contains it.
const IN_FOOTER: u64 = u64::MAX;

/// The entry of a grain that contains zeros, with [`flag::ZERO_GRAINS`].
const ZERO_GRAIN: u32 = 1;

/// The flags of an extent.
mod flag {
    /// The bytes of `line_ends` are valid.
    pub(super) const LINE_ENDS: u32 = 1 << 0;
    /// The second copy of the tables is valid.
    pub(super) const REDUNDANT_TABLES: u32 = 1 << 1;
    /// An entry can state that its grain contains zeros.
    pub(super) const ZERO_GRAINS: u32 = 1 << 2;
    /// The grains are compressed.
    pub(super) const COMPRESSED: u32 = 1 << 16;
    /// The size of each compressed grain is in front of it.
    pub(super) const MARKERS: u32 = 1 << 17;
    /// All flags.
    pub(super) const ALL: u32 = LINE_ENDS | REDUNDANT_TABLES | ZERO_GRAINS | COMPRESSED | MARKERS;
}

/// The header of an extent. All positions and sizes are in sectors.
#[derive(FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct Header {
    /// See [`SIGNATURE`].
    signature: [u8; 4],
    /// The version, from 1 to 3.
    version: U32,
    /// See [`flag`].
    flags: U32,
    /// The size of the disk in the extent.
    capacity: U64,
    /// The size of a grain.
    grain_size: U64,
    /// The position of the descriptor, or 0.
    descriptor_position: U64,
    /// The size of the descriptor.
    descriptor_size: U64,
    /// See [`TABLE_LENGTH`].
    table_length: U32,
    /// The position of the second copy of the level 1 table.
    redundant_table_position: U64,
    /// The position of the level 1 table, the *grain directory*.
    table_position: U64,
    /// The number of sectors in front of the first grain.
    overhead: U64,
    /// Whether a program that wrote to the extent did not close it.
    is_open: u8,
    /// Characters that a transfer as text would change.
    line_ends: [u8; 4],
    /// 0 for no compression, and 1 for deflate.
    compression: U16,
    /// Unused.
    rest: [u8; 433],
}

/// A sparse extent.
pub(super) struct SparseExtent<'file> {
    /// The file.
    file: SourceFile<'file>,
    /// The header, or the footer if only that contains the position of the table.
    header: Header,
}

/// Returns whether a file starts like a sparse extent.
pub(super) fn has_signature(file: &SourceFile<'_>) -> Result<bool, FormatError> {
    if file.size < SECTOR_SIZE {
        return Ok(false);
    }
    Ok(file.read::<[u8; 4]>(0, "header")? == SIGNATURE)
}

impl<'file> SparseExtent<'file> {
    /// Reads and checks the header.
    pub(super) fn read(file: SourceFile<'file>) -> Result<Self, FormatError> {
        if !has_signature(&file)? {
            return Err(file.other_format(ImageFormat::Vmdk));
        }
        let mut header: Header = file.read(0, "header")?;
        if header.table_position.get() == IN_FOOTER {
            // The last sector is a marker for the end of the stream.
            let position = file.size.saturating_sub(2 * SECTOR_SIZE);
            header = file.read(position, "footer")?;
            if header.signature != SIGNATURE || header.table_position.get() == IN_FOOTER {
                return Err(FormatError::InvalidField {
                    field: "position of the grain directory",
                    value: IN_FOOTER,
                });
            }
        }
        header.check()?;
        Ok(Self { file, header })
    }

    /// Returns the number of sectors of the disk in the extent.
    pub(super) fn sector_count(&self) -> u64 {
        self.header.capacity.get()
    }

    /// Returns the size of a grain in bytes.
    pub(super) fn grain_size(&self) -> u64 {
        self.header.grain_size.get().saturating_mul(SECTOR_SIZE)
    }

    /// Returns the position and the size of the descriptor in bytes, if the extent contains one.
    pub(super) fn descriptor_range(&self) -> Option<(u64, u64)> {
        let position = self.header.descriptor_position.get();
        let size = self.header.descriptor_size.get();
        (position > 0).then(|| {
            // A result that is too large is beyond the end of the file.
            let position = position.saturating_mul(SECTOR_SIZE);
            (position, size.saturating_mul(SECTOR_SIZE))
        })
    }

    /// Adds the first `sector_count` sectors to a map.
    pub(super) fn add_to(
        &self,
        map: &mut MapBuilder,
        sector_count: u64,
        tables_left: &mut u64,
    ) -> Result<(), FormatError> {
        if sector_count > self.sector_count() {
            return Err(FormatError::InvalidField {
                field: "size of the extent",
                value: self.sector_count(),
            });
        }
        let sectors_per_table = self.header.grain_size.get().saturating_mul(TABLE_LENGTH);
        let table_count = sector_count.div_ceil(sectors_per_table);
        let size = table_count.saturating_mul(TABLE_SIZE);
        *tables_left = tables_left.checked_sub(size).ok_or(FormatError::TooLarge)?;
        // The limit is much smaller than the address space.
        let count = usize::try_from(table_count).unwrap_or(0);
        let mut directory = vec![U32::new_zeroed(); count];
        let position = self.header.table_position.get();
        let position = position.saturating_mul(SECTOR_SIZE);
        let part = "grain directory";
        self.file.read_array(position, &mut directory, part)?;
        let mut table = [U32::new_zeroed(); 512];
        let mut sectors_left = sector_count;
        for entry in directory {
            let covered = sectors_per_table.min(sectors_left);
            sectors_left = sectors_left.saturating_sub(covered);
            if entry.get() == 0 {
                map.push_zeros(covered)?;
                continue;
            }
            let position = u64::from(entry.get()).saturating_mul(SECTOR_SIZE);
            self.file.read_array(position, &mut table, "grain table")?;
            self.add_grains(&table, covered, map)?;
        }
        Ok(())
    }

    /// Adds the grains of a table, which describe `sector_count` sectors.
    fn add_grains(
        &self,
        table: &[U32],
        sector_count: u64,
        map: &mut MapBuilder,
    ) -> Result<(), FormatError> {
        let grain_size = self.header.grain_size.get();
        let has_zero_grains = self.header.flags.get() & flag::ZERO_GRAINS != 0;
        let mut sectors_left = sector_count;
        for entry in table {
            // The extent can end within its last grain.
            let count = grain_size.min(sectors_left);
            sectors_left = sectors_left.saturating_sub(count);
            let position = u64::from(entry.get()).saturating_mul(SECTOR_SIZE);
            match entry.get() {
                _ if count == 0 => break,
                0 => map.push_zeros(count)?,
                ZERO_GRAIN if has_zero_grains => map.push_zeros(count)?,
                _ if self.header.is_compressed() => {
                    // A grain has at most 4096 sectors.
                    let count = u32::try_from(count).unwrap_or(0);
                    let size = max_stored_size(self.grain_size());
                    let encoding = Encoding::Grain {
                        size_exponent: u8::try_from(self.grain_size().ilog2()).unwrap_or(0),
                    };
                    map.push_block(count, &self.file, position, size, encoding)?;
                }
                _ => map.push_data(count, &self.file, position, "grain")?,
            }
        }
        Ok(())
    }
}

/// Returns the maximum size of a compressed grain with its marker. The exact size is only in the
/// marker, and a read of each marker at the start would take too long. Deflate adds at most 5 bytes
/// to each 16 KiB, and zlib adds 6 bytes.
fn max_stored_size(grain_size: u64) -> u32 {
    let additional = (grain_size / (16 << 10))
        .saturating_mul(5)
        .saturating_add(64);
    let marker = u64::try_from(GRAIN_MARKER_SIZE).unwrap_or(0);
    let size = grain_size.saturating_add(additional).saturating_add(marker);
    // A grain has at most 2 MiB.
    u32::try_from(size).unwrap_or(u32::MAX)
}

impl Header {
    /// Returns whether the grains are compressed.
    fn is_compressed(&self) -> bool {
        self.flags.get() & flag::COMPRESSED != 0
    }

    /// Checks all fields that matter to a reader.
    fn check(&self) -> Result<(), FormatError> {
        /// A line feed, a character that is none, and both characters of a line end of Windows.
        const LINE_ENDS: [u8; 4] = *b"\n \r\n";
        let (version, flags) = (self.version.get(), self.flags.get());
        if !(1..=3).contains(&version) {
            return Err(Unsupported::Version(version).into());
        }
        if flags & !flag::ALL != 0 {
            return Err(Unsupported::UnknownFeatures((flags & !flag::ALL).into()).into());
        }
        if self.is_open != 0 {
            return Err(Unsupported::UncleanShutdown.into());
        }
        let invalid = |field, value| Err(FormatError::InvalidField { field, value });
        if flags & flag::LINE_ENDS != 0 && self.line_ends != LINE_ENDS {
            let value = u32::from_be_bytes(self.line_ends);
            return invalid(
                "line end, which a transfer as text has changed,",
                value.into(),
            );
        }
        let grain_size = self.grain_size.get();
        if !grain_size.is_power_of_two() || grain_size > MAX_GRAIN {
            return invalid("grain size", grain_size);
        }
        if u64::from(self.table_length.get()) != TABLE_LENGTH {
            return invalid("length of a grain table", self.table_length.get().into());
        }
        match (self.is_compressed(), self.compression.get()) {
            (false, 0) => Ok(()),
            // Without markers, the size of a compressed grain is unknown.
            (true, 1) if flags & flag::MARKERS != 0 => Ok(()),
            (_, 0 | 1) => invalid("set of flags", flags.into()),
            (_, method) => Err(Unsupported::Compression(method.into()).into()),
        }
    }
}
