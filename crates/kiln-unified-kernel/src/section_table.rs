//! The section table of an EFI program, which has the format PE.

use std::io;

use crate::FilePart;

/// The magic number at the start of an EFI program.
const PROGRAM_MAGIC: [u8; 2] = *b"MZ";

/// The offset of the pointer to the header of an EFI program.
const HEADER_POINTER: u64 = 0x3c;

/// The size of the main header. The optional header follows, and then the section table.
const HEADER_SIZE: u64 = 24;

/// The size of an entry of the table.
const ENTRY_SIZE: u64 = 40;

/// The unread entries of a section table.
#[derive(Debug)]
pub(crate) struct SectionTable<'file> {
    /// The EFI program.
    file: FilePart<'file>,
    /// The position of the next entry.
    position: u64,
    /// The number of unread entries.
    left: u16,
}

/// An entry of the table. The position and the size are untrusted.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Section {
    /// The name, which ends with zeros if it has less than 8 bytes.
    pub(crate) name: [u8; 8],
    /// The position in the file.
    pub(crate) position: u32,
    /// The size of the content.
    pub(crate) size: u32,
}

impl<'file> SectionTable<'file> {
    /// Finds the section table. Returns `None` if the file is not an EFI program.
    pub(crate) fn read(file: FilePart<'file>) -> io::Result<Option<Self>> {
        if file.read(0)? != Some(PROGRAM_MAGIC) {
            return Ok(None);
        }
        let Some(header) = file.read(HEADER_POINTER)?.map(u32::from_le_bytes) else {
            return Ok(None);
        };
        let header = u64::from(header);
        // The signature, the machine, the number of sections, three fields for symbols, the size of
        // the optional header, and flags.
        let Some([b'P', b'E', 0, 0, _, _, count_low, count_high, fields @ ..]) =
            file.read::<24>(header)?
        else {
            return Ok(None);
        };
        let optional_size = u16::from_le_bytes([fields[12], fields[13]]);
        Ok(Some(Self {
            file,
            position: header
                .saturating_add(HEADER_SIZE)
                .saturating_add(optional_size.into()),
            left: u16::from_le_bytes([count_low, count_high]),
        }))
    }
}

/// Returns the entries. The iterator ends early if the file does.
impl Iterator for SectionTable<'_> {
    type Item = io::Result<Section>;

    fn next(&mut self) -> Option<Self::Item> {
        self.left = self.left.checked_sub(1)?;
        let entry = match self.file.read::<24>(self.position).transpose()? {
            Ok(entry) => entry,
            Err(error) => return Some(Err(error)),
        };
        self.position = self.position.saturating_add(ENTRY_SIZE);
        let ([name_start, name_end, size, _, file_size, position], _) = entry.as_chunks::<4>()
        else {
            return None;
        };
        let [size, file_size, position] =
            [size, file_size, position].map(|field| u32::from_le_bytes(*field));
        let mut name = [0; 8];
        name.copy_from_slice([*name_start, *name_end].as_flattened());
        Some(Ok(Section {
            name,
            position,
            // The file contains the section with padding.
            size: size.min(file_size),
        }))
    }
}
