//! The common header of the EFI tables, with its checksum.

/// The version of the UEFI specification: 2.10. The lower half is the minor version, times ten.
const REVISION: u32 = 0x0002_0064;

/// The size of the header.
const HEADER_SIZE: usize = 24;

/// The position of the checksum in the header.
const CHECKSUM: std::ops::Range<usize> = 16..20;

/// Returns a table that consists of the header and `content`.
pub(crate) fn table(signature: [u8; 8], content: &[u8]) -> Vec<u8> {
    // All tables are far smaller than 4 GiB.
    let size = u32::try_from(HEADER_SIZE + content.len()).unwrap_or(u32::MAX);
    let mut table = [
        &signature[..],
        &REVISION.to_le_bytes(),
        &size.to_le_bytes(),
        // The checksum, which is computed below, and a reserved field.
        &[0; 8],
        content,
    ]
    .concat();
    let checksum = checksum(&table);
    table[CHECKSUM].copy_from_slice(&checksum.to_le_bytes());
    table
}

/// Returns the CRC-32 of Ethernet, which EFI uses. The tables are small, so a loop over their bits
/// is sufficient.
fn checksum(bytes: &[u8]) -> u32 {
    /// The polynomial, with the lowest power in the highest bit.
    const POLYNOMIAL: u32 = 0xedb8_8320;
    let after_byte = |remainder: u32, byte: &u8| {
        (0..8).fold(remainder ^ u32::from(*byte), |remainder, _| {
            let carry = remainder & 1;
            (remainder >> 1) ^ (POLYNOMIAL * carry)
        })
    };
    !bytes.iter().fold(u32::MAX, after_byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_is_that_of_ethernet() {
        // The check value in the catalogue of CRC algorithms.
        assert_eq!(checksum(b"123456789"), 0xcbf4_3926);
    }
}
