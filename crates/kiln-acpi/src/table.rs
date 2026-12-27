//! The common header of all tables.

use crate::AcpiError;

/// The size of the header.
pub(crate) const HEADER_SIZE: usize = 36;

/// The offset of the checksum in the header.
const CHECKSUM: usize = 9;

/// The vendor (OEM ID).
pub(crate) const VENDOR: [u8; 6] = *b"KILN  ";

/// The model of the machine (OEM table ID).
const MACHINE: [u8; 8] = *b"MICROVM ";

/// The version of the machine model.
const MACHINE_VERSION: u32 = 1;

/// The ID of the program that created the table.
const CREATOR: [u8; 4] = *b"KILN";

/// The version of the program that created the table.
const CREATOR_VERSION: u32 = 1;

/// Returns a table that consists of the header and `content`.
pub(crate) fn table(
    signature: [u8; 4],
    revision: u8,
    content: &[u8],
) -> Result<Vec<u8>, AcpiError> {
    let size = HEADER_SIZE.saturating_add(content.len());
    let size = u32::try_from(size).map_err(|_| AcpiError::TooLarge {
        limit: u32::MAX.into(),
    })?;
    let mut table = [
        &signature[..],
        &size.to_le_bytes(),
        // The second byte is the checksum, which is computed below.
        &[revision, 0],
        &VENDOR,
        &MACHINE,
        &MACHINE_VERSION.to_le_bytes(),
        &CREATOR,
        &CREATOR_VERSION.to_le_bytes(),
        content,
    ]
    .concat();
    table[CHECKSUM] = checksum(&table);
    Ok(table)
}

/// Returns the checksum, which makes the sum of all bytes zero. The checksum field in `bytes` must
/// be zero.
pub(crate) fn checksum(bytes: &[u8]) -> u8 {
    bytes
        .iter()
        .copied()
        .fold(0, u8::wrapping_add)
        .wrapping_neg()
}
