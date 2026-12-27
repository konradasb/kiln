//! The descriptor of a VMDK image: a text with the extents of the disk.
//!
//! ```text
//! # Disk DescriptorFile
//! version=1
//! parentCID=ffffffff
//! createType="monolithicFlat"
//! RW 20480 FLAT "disk-flat.vmdk" 0
//! ```

use crate::source_file::SourceFile;
use crate::{FormatError, Unsupported};

/// The start of a descriptor in a file of its own.
const SIGNATURE: &[u8] = b"# Disk Descriptor";

/// The maximum size of a descriptor. Usual descriptors have less than 1 KiB.
const MAX_SIZE: usize = 64 << 10;

/// The types of images whose extents this module can read.
const TYPES: [&[u8]; 6] = [
    b"monolithicFlat",
    b"monolithicSparse",
    b"streamOptimized",
    b"twoGbMaxExtentFlat",
    b"twoGbMaxExtentSparse",
    b"vmfs",
];

/// The ID of the parent if there is none.
const NO_PARENT: &[u8] = b"ffffffff";

/// The parts of a descriptor that matter to a reader.
#[derive(Debug)]
pub(super) struct Descriptor {
    /// The extents in the order of the disk.
    pub(super) extents: Vec<Extent>,
}

/// Consecutive sectors of the disk.
#[derive(Debug)]
pub(super) struct Extent {
    /// The number of sectors.
    pub(super) sector_count: u64,
    /// The location of the sectors.
    pub(super) kind: ExtentKind,
}

/// The location of the sectors of an extent.
#[derive(Debug)]
pub(super) enum ExtentKind {
    /// The extent contains zeros.
    Zero,
    /// The extent is in a file, byte for byte.
    Flat {
        /// The name of the file.
        name: Vec<u8>,
        /// The first sector of the extent in the file.
        first_sector: u64,
    },
    /// The extent consists of grains.
    Sparse {
        /// The name of the file.
        name: Vec<u8>,
    },
}

/// Returns whether a file starts like a descriptor.
pub(super) fn has_signature(file: &SourceFile<'_>) -> Result<bool, FormatError> {
    if file.size < 21 {
        return Ok(false);
    }
    let start = file.read_bytes(0, SIGNATURE.len(), "descriptor")?;
    Ok(start == SIGNATURE)
}

impl ExtentKind {
    /// Returns the name of the file with the extent.
    pub(super) fn file_name(&self) -> Option<&[u8]> {
        match self {
            Self::Zero => None,
            Self::Flat { name, .. } | Self::Sparse { name } => Some(name),
        }
    }
}

impl Descriptor {
    /// Reads the descriptor of `size` bytes at `position`. Zeros can follow it.
    pub(super) fn read(
        file: &SourceFile<'_>,
        position: u64,
        size: u64,
    ) -> Result<Self, FormatError> {
        let in_memory = usize::try_from(size).ok().filter(|size| *size <= MAX_SIZE);
        let in_memory = in_memory.ok_or(FormatError::InvalidField {
            field: "size of the descriptor",
            value: size,
        })?;
        let bytes = file.read_bytes(position, in_memory, "descriptor")?;
        let text = bytes.split(|byte| *byte == 0).next().unwrap_or_default();
        Self::parse(text)
    }

    /// Parses a descriptor.
    fn parse(text: &[u8]) -> Result<Self, FormatError> {
        let mut kind = None;
        let mut extents = Vec::new();
        for (number, line) in (1..).zip(text.split(|byte| *byte == b'\n')) {
            let line = line.trim_ascii();
            if line.is_empty() || line.starts_with(b"#") {
                continue;
            }
            if let Some((key, value)) = assignment(line) {
                match key {
                    b"createType" => kind = Some(value),
                    b"parentCID" if !value.eq_ignore_ascii_case(NO_PARENT) => {
                        return Err(Unsupported::Differencing.into());
                    }
                    _ => {}
                }
                continue;
            }
            extents.push(Extent::parse(line, number)?);
        }
        let kind = kind.unwrap_or_default();
        if !TYPES.contains(&kind) {
            let kind = String::from_utf8_lossy(kind).into_owned();
            return Err(Unsupported::ImageType(kind).into());
        }
        Ok(Self { extents })
    }

    /// Returns the number of sectors of the disk.
    pub(super) fn sector_count(&self) -> Result<u64, FormatError> {
        let mut counts = self.extents.iter().map(|extent| extent.sector_count);
        let sum = counts.try_fold(0_u64, u64::checked_add);
        sum.ok_or(FormatError::TooLarge)
    }
}

/// Returns the key and the value of a line such as `createType="vmfs"`. The line of an extent can
/// contain the sign only in the name of its file.
fn assignment(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let position = line.iter().position(|byte| *byte == b'=')?;
    let (key, value) = line.split_at_checked(position)?;
    if key.contains(&b'"') {
        return None;
    }
    let value = value.strip_prefix(b"=").unwrap_or(value).trim_ascii();
    let unquoted = value
        .strip_prefix(b"\"")
        .and_then(|value| value.strip_suffix(b"\""));
    Some((key.trim_ascii(), unquoted.unwrap_or(value)))
}

impl Extent {
    /// Parses a line such as `RW 20480 FLAT "disk-flat.vmdk" 0`.
    fn parse(line: &[u8], number: u64) -> Result<Self, FormatError> {
        let invalid = || FormatError::InvalidField {
            field: "number of an invalid line in the descriptor",
            value: number,
        };
        let mut parts = line.splitn(3, |byte| *byte == b'"');
        let start = parts.next().unwrap_or_default();
        let name = parts.next().map(<[u8]>::to_vec);
        let end = parts.next().unwrap_or_default().trim_ascii();
        let mut words = start
            .split(u8::is_ascii_whitespace)
            .filter(|word| !word.is_empty());
        let access = words.next().unwrap_or_default();
        if !matches!(access, b"RW" | b"RDONLY") {
            return Err(invalid());
        }
        let sector_count = words.next().and_then(parse_number).ok_or_else(invalid)?;
        let kind = words.next().unwrap_or_default();
        if words.next().is_some() {
            return Err(invalid());
        }
        let kind = match (kind, name) {
            (b"ZERO", None) => ExtentKind::Zero,
            (b"FLAT" | b"VMFS", Some(name)) => ExtentKind::Flat {
                name,
                first_sector: match end {
                    b"" => 0,
                    end => parse_number(end).ok_or_else(invalid)?,
                },
            },
            (b"SPARSE", Some(name)) => ExtentKind::Sparse { name },
            (kind, _) => {
                let kind = String::from_utf8_lossy(kind).into_owned();
                return Err(Unsupported::ExtentType(kind).into());
            }
        };
        Ok(Self { sector_count, kind })
    }
}

/// Parses a decimal number.
fn parse_number(text: &[u8]) -> Option<u64> {
    str::from_utf8(text).ok()?.parse().ok()
}
