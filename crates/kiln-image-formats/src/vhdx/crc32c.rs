//! CRC-32C, the checksum of the structures in a VHDX image.

/// The polynomial of Castagnoli, with the bits in reverse order.
const POLYNOMIAL: u32 = 0x82f6_3b78;

/// The checksums of all bytes.
const TABLE: [u32; 256] = table();

/// Computes [`TABLE`].
const fn table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut remainder: u32 = 0;
    // The loops run at compile time, where an overflow or an invalid index is a compiler error.
    let mut index = 0;
    while index < table.len() {
        let mut checksum = remainder;
        let mut bit = 0;
        while bit < 8 {
            let divisor = if checksum & 1 == 1 { POLYNOMIAL } else { 0 };
            checksum = checksum >> 1 ^ divisor;
            bit += 1;
        }
        table[index] = checksum;
        index += 1;
        remainder += 1;
    }
    table
}

/// Returns the checksum of `bytes`.
pub(crate) fn crc32c(bytes: &[u8]) -> u32 {
    let checksum = bytes.iter().fold(u32::MAX, |checksum, byte| {
        let [low, ..] = checksum.to_le_bytes();
        // The table has an entry for each value of a byte.
        let remainder = TABLE.get(usize::from(low ^ byte)).copied().unwrap_or(0);
        checksum >> 8 ^ remainder
    });
    !checksum
}

#[cfg(test)]
mod tests {
    use super::crc32c;

    #[test]
    fn the_checksum_of_the_standard_example_is_right() {
        assert_eq!(crc32c(b"123456789"), 0xe306_9283);
        assert_eq!(crc32c(&[]), 0);
    }
}
