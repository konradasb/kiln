//! The header of a qcow2 image, with its extensions.

use zerocopy::big_endian::{U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

use crate::block::Encoding;
use crate::image_map::SECTOR_SIZE;
use crate::source_file::SourceFile;
use crate::{FormatError, ImageFormat, Unsupported};

/// The first bytes of an image.
pub(super) const SIGNATURE: [u8; 4] = *b"QFI\xfb";

/// The size of the header in version 2, and of the first part in version 3.
const FIRST_PART_SIZE: u32 = 72;

/// The position of the compression method, which is after the fields that every image of version 3
/// has.
const COMPRESSION_POSITION: u32 = 104;

/// The maximum length of the name of a backing file.
const MAX_NAME: u32 = 1023;

/// The exponents of the smallest and the largest cluster size: 512 bytes and 2 MiB.
const CLUSTER_BITS: std::ops::RangeInclusive<u32> = 9..=21;

/// The smallest cluster size with extended level 2 entries: 16 KiB. A subcluster then has 512
/// bytes.
const MIN_EXTENDED_CLUSTER_BITS: u32 = 14;

/// The features that a reader must know.
mod feature {
    /// A program that wrote to the image did not close it.
    pub(super) const NOT_CLOSED: u64 = 1 << 0;
    /// A program has found an error in the metadata.
    pub(super) const CORRUPT: u64 = 1 << 1;
    /// The clusters are in another file.
    pub(super) const DATA_FILE: u64 = 1 << 2;
    /// The header contains a compression method other than deflate.
    pub(super) const COMPRESSION: u64 = 1 << 3;
    /// The level 2 entries contain a bitmap of subclusters.
    pub(super) const EXTENDED_ENTRIES: u64 = 1 << 4;
}

/// The types of the header extensions that matter to a reader.
mod extension {
    /// The end of the extensions.
    pub(super) const END: u32 = 0;
    /// The format of the backing file.
    pub(super) const BACKING_FORMAT: u32 = 0xe279_2aca;
    /// The name of the file that contains the clusters.
    pub(super) const DATA_FILE: u32 = 0x4441_5441;
}

/// The fields that all versions have.
#[derive(FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct FirstPart {
    /// See [`SIGNATURE`].
    signature: [u8; 4],
    /// The version.
    version: U32,
    /// The position of the name of the backing file, or 0.
    backing_name_position: U64,
    /// The length of the name of the backing file.
    backing_name_size: U32,
    /// The exponent of the cluster size.
    cluster_bits: U32,
    /// The size of the disk in bytes.
    size: U64,
    /// The encryption method, or 0.
    encryption: U32,
    /// The number of entries of the level 1 table.
    level_1_count: U32,
    /// The position of the level 1 table.
    level_1_position: U64,
    /// The reference counts and the internal snapshots, which are irrelevant to a reader.
    for_writers: [U32; 6],
}

/// The additional fields of version 3.
#[derive(FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct SecondPart {
    /// The features that a reader must know.
    incompatible_features: U64,
    /// The features that a reader can ignore, and those that a writer must reset.
    other_features: [U64; 2],
    /// The width of a reference count.
    reference_count_order: U32,
    /// The size of the header.
    header_size: U32,
}

/// The header of an extension.
#[derive(Clone, Copy, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct ExtensionHeader {
    /// The type.
    kind: U32,
    /// The size of the data, without padding to a multiple of 8 bytes.
    size: U32,
}

/// The parts of a header that matter to a reader.
#[derive(Debug)]
pub(super) struct Header {
    /// The version, 2 or 3.
    pub(super) version: u32,
    /// The exponent of the cluster size.
    pub(super) cluster_bits: u32,
    /// The size of the disk.
    pub(super) sector_count: u64,
    /// The number of entries of the level 1 table.
    pub(super) level_1_count: u32,
    /// The position of the level 1 table.
    pub(super) level_1_position: u64,
    /// Whether the level 2 entries contain a bitmap of subclusters.
    pub(super) has_subclusters: bool,
    /// The encoding of compressed clusters.
    pub(super) compression: Encoding,
    /// The name of the file that contains the clusters, if they are not in the image.
    pub(super) data_file: Option<Vec<u8>>,
    /// The backing file, which contains the clusters that the image lacks.
    pub(super) backing: Option<BackingFile>,
}

/// The backing file of an image.
#[derive(Debug)]
pub(super) struct BackingFile {
    /// The name in the image.
    pub(super) name: Vec<u8>,
    /// The format.
    pub(super) format: BackingFormat,
}

/// The format of a backing file.
#[derive(Clone, Copy, Debug)]
pub(super) enum BackingFormat {
    /// The content of the disk, byte for byte.
    Raw,
    /// qcow2.
    Qcow2,
}

/// The fields that depend on the version.
struct Features {
    /// The incompatible features.
    bits: u64,
    /// The size of the header, which is the position of the first extension.
    header_size: u32,
}

/// The data of the known extensions.
#[derive(Default)]
struct Extensions {
    /// The format of the backing file.
    backing_format: Option<Vec<u8>>,
    /// The name of the file that contains the clusters.
    data_file: Option<Vec<u8>>,
}

impl Header {
    /// Reads and validates the header.
    pub(super) fn read(file: &SourceFile<'_>) -> Result<Self, FormatError> {
        let first = read_first_part(file)?;
        let cluster_bits = first.cluster_bits.get();
        if !CLUSTER_BITS.contains(&cluster_bits) {
            return Err(invalid("cluster size exponent", cluster_bits.into()));
        }
        if first.encryption.get() != 0 {
            return Err(Unsupported::Encryption.into());
        }
        let size = first.size.get();
        if !size.is_multiple_of(SECTOR_SIZE) {
            return Err(invalid("size of the disk", size));
        }
        let level_1_position = first.level_1_position.get();
        if !level_1_position.is_multiple_of(1 << cluster_bits) {
            return Err(invalid("position of the level 1 table", level_1_position));
        }
        let features = Features::read(&first, file)?;
        let has_subclusters = features.bits & feature::EXTENDED_ENTRIES != 0;
        if has_subclusters && cluster_bits < MIN_EXTENDED_CLUSTER_BITS {
            return Err(invalid("cluster size exponent", cluster_bits.into()));
        }
        let mut extensions = Extensions::read(&first, features.header_size, file)?;
        let data_file = extensions.data_file.take();
        let has_data_file = features.bits & feature::DATA_FILE != 0;
        Ok(Self {
            version: first.version.get(),
            cluster_bits,
            sector_count: size / SECTOR_SIZE,
            level_1_count: first.level_1_count.get(),
            level_1_position,
            has_subclusters,
            compression: features.compression(file)?,
            data_file: match (has_data_file, data_file) {
                (true, None) => return Err(invalid("name of the data file", 0)),
                (true, name) => name,
                // QEMU ignores the extension without the feature.
                (false, _) => None,
            },
            backing: read_backing_file(&first, &extensions, file)?,
        })
    }

    /// Returns the size of a level 2 entry.
    pub(super) fn entry_size(&self) -> u64 {
        if self.has_subclusters { 16 } else { 8 }
    }

    /// Returns the number of sectors of a cluster.
    pub(super) fn sectors_per_cluster(&self) -> u64 {
        (1 << self.cluster_bits) / SECTOR_SIZE
    }

    /// Returns the number of sectors that a level 2 table describes. The table fills a cluster.
    pub(super) fn sectors_per_table(&self) -> u64 {
        // At most 2^21 / 8 entries for 2^12 sectors each.
        ((1 << self.cluster_bits) / self.entry_size()).saturating_mul(self.sectors_per_cluster())
    }

    /// Returns the position of the level 2 table for a level 1 entry, or nothing if no cluster of
    /// the table exists.
    pub(super) fn table_position(&self, entry: u64) -> Result<Option<u64>, FormatError> {
        /// The bits that contain the position.
        const POSITION: u64 = 0x00ff_ffff_ffff_fe00;
        /// The bit for writers: whether the reference count of the table is one.
        const IS_UNSHARED: u64 = 1 << 63;
        let position = entry & POSITION;
        let has_reserved_bits = entry & !(POSITION | IS_UNSHARED) != 0;
        if has_reserved_bits || !position.is_multiple_of(1 << self.cluster_bits) {
            return Err(invalid("level 1 entry", entry));
        }
        Ok((position != 0).then_some(position))
    }
}

impl Features {
    /// Reads the fields that depend on the version, and checks that all features are supported.
    fn read(first: &FirstPart, file: &SourceFile<'_>) -> Result<Self, FormatError> {
        if first.version.get() == 2 {
            return Ok(Self {
                bits: 0,
                header_size: FIRST_PART_SIZE,
            });
        }
        let second: SecondPart = file.read(FIRST_PART_SIZE.into(), "header")?;
        let bits = second.incompatible_features.get();
        let header_size = second.header_size.get();
        let known = feature::NOT_CLOSED
            | feature::CORRUPT
            | feature::DATA_FILE
            | feature::COMPRESSION
            | feature::EXTENDED_ENTRIES;
        if bits & !known != 0 {
            return Err(Unsupported::UnknownFeatures(bits & !known).into());
        }
        if bits & feature::CORRUPT != 0 {
            return Err(Unsupported::MarkedCorrupt.into());
        }
        if bits & feature::NOT_CLOSED != 0 {
            return Err(Unsupported::NotClosed.into());
        }
        let is_valid = header_size >= COMPRESSION_POSITION
            && header_size.is_multiple_of(8)
            && u64::from(header_size) <= first.cluster_size();
        if !is_valid {
            return Err(invalid("size of the header", header_size.into()));
        }
        Ok(Self { bits, header_size })
    }

    /// Returns the encoding of compressed clusters.
    fn compression(&self, file: &SourceFile<'_>) -> Result<Encoding, FormatError> {
        let method = if self.header_size > COMPRESSION_POSITION {
            file.read::<u8>(COMPRESSION_POSITION.into(), "header")?
        } else {
            0
        };
        // The feature is set if and only if the method is not deflate.
        match (self.bits & feature::COMPRESSION != 0, method) {
            (false, 0) => Ok(Encoding::Deflate),
            (true, 1) => Ok(Encoding::Zstd),
            (true, 2..) => Err(Unsupported::Compression(method.into()).into()),
            _ => Err(invalid("compression method", method.into())),
        }
    }
}

impl Extensions {
    /// Reads the extensions, which start at `start` and end before the name of the backing file or
    /// at the end of the first cluster.
    fn read(first: &FirstPart, start: u32, file: &SourceFile<'_>) -> Result<Self, FormatError> {
        let end = match first.backing_name_position.get() {
            0 => first.cluster_size(),
            position => position.min(first.cluster_size()),
        };
        // An image without extensions can end before the end of the cluster.
        let size = end.min(file.size).saturating_sub(start.into());
        let size = usize::try_from(size).unwrap_or(0);
        let bytes = file.read_bytes(start.into(), size, "header extension")?;
        let mut rest = bytes.as_slice();
        let mut found = Self::default();
        while let Ok((header, data)) = ExtensionHeader::read_from_prefix(rest) {
            let size = header.size.get();
            if header.kind.get() == extension::END {
                break;
            }
            let data_size = usize::try_from(size).unwrap_or(usize::MAX);
            let too_long = || invalid("size of a header extension", size.into());
            let content = data.get(..data_size).ok_or_else(too_long)?;
            match header.kind.get() {
                extension::BACKING_FORMAT => found.backing_format = Some(content.to_vec()),
                extension::DATA_FILE => found.data_file = Some(content.to_vec()),
                // Extensions that a reader must know have a feature bit too.
                _ => {}
            }
            let padded = data_size.checked_next_multiple_of(8);
            rest = padded.and_then(|size| data.get(size..)).unwrap_or_default();
        }
        Ok(found)
    }
}

impl FirstPart {
    /// Returns the size of a cluster, whose exponent is valid.
    fn cluster_size(&self) -> u64 {
        1 << self.cluster_bits.get().min(*CLUSTER_BITS.end())
    }
}

/// Reads the fields that all versions have, and checks the signature and the version.
fn read_first_part(file: &SourceFile<'_>) -> Result<FirstPart, FormatError> {
    let has_signature = file
        .read::<[u8; 4]>(0, "header")
        .is_ok_and(|signature| signature == SIGNATURE);
    if !has_signature {
        return Err(file.other_format(ImageFormat::Qcow2));
    }
    let first: FirstPart = file.read(0, "header")?;
    match first.version.get() {
        2 | 3 => Ok(first),
        version => Err(Unsupported::Version(version).into()),
    }
}

/// Reads the name of the backing file, if there is one.
fn read_backing_file(
    first: &FirstPart,
    extensions: &Extensions,
    file: &SourceFile<'_>,
) -> Result<Option<BackingFile>, FormatError> {
    let (position, size) = (
        first.backing_name_position.get(),
        first.backing_name_size.get(),
    );
    if position == 0 || size == 0 {
        return Ok(None);
    }
    let end = position.checked_add(size.into());
    if size > MAX_NAME || end.is_none_or(|end| end > first.cluster_size()) {
        return Err(invalid("name of the backing file", position));
    }
    let size = usize::try_from(size).unwrap_or(0);
    let name = file.read_bytes(position, size, "name of the backing file")?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let format = match extensions.backing_format.as_deref() {
        Some(b"raw") => BackingFormat::Raw,
        Some(b"qcow2") => BackingFormat::Qcow2,
        Some(other) => return Err(Unsupported::BackingFormat(text(other)).into()),
        None => return Err(Unsupported::NoBackingFormat { name: text(&name) }.into()),
    };
    Ok(Some(BackingFile { name, format }))
}

/// Returns the error for an invalid field.
pub(super) fn invalid(field: &'static str, value: u64) -> FormatError {
    FormatError::InvalidField { field, value }
}
