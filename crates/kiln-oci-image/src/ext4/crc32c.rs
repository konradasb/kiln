//! CRC-32C, the checksum of the metadata of ext4.
//!
//! A conversion computes it over each inode and each directory, so this implementation processes
//! eight bytes at a time with eight tables. Unlike the common definition, the functions of Linux
//! neither start with an inversion nor end with one.

/// The polynomial of Castagnoli, with the bits in reverse order.
const POLYNOMIAL: u32 = 0x82f6_3b78;

/// Table `n` contains the checksum of each byte that is followed by `n` zeros.
static TABLES: [[u32; 256]; 8] = tables();

/// Computes [`TABLES`].
const fn tables() -> [[u32; 256]; 8] {
    let mut tables = [[0; 256]; 8];
    // The loops run at compile time, where an overflow or an invalid index is a compiler error.
    let mut remainder: u32 = 0;
    let mut index = 0;
    while index < 256 {
        let mut checksum = remainder;
        let mut bit = 0;
        while bit < 8 {
            let divisor = if checksum & 1 == 1 { POLYNOMIAL } else { 0 };
            checksum = checksum >> 1 ^ divisor;
            bit += 1;
        }
        tables[0][index] = checksum;
        index += 1;
        remainder += 1;
    }
    let mut table = 1;
    while table < 8 {
        let mut index = 0;
        while index < 256 {
            let previous = tables[table - 1][index];
            let [low, ..] = previous.to_le_bytes();
            // A cast is the only conversion in a constant function.
            #[expect(clippy::as_conversions, reason = "a byte always fits")]
            let low = low as usize;
            tables[table][index] = previous >> 8 ^ tables[0][low];
            index += 1;
        }
        table += 1;
    }
    tables
}

/// Returns the entry of a table for a byte.
fn entry(table: &[u32; 256], byte: u8) -> u32 {
    // A table has an entry for each value of a byte.
    table.get(usize::from(byte)).copied().unwrap_or(0)
}

/// Continues a checksum with `bytes`.
pub(super) fn crc32c(checksum: u32, bytes: &[u8]) -> u32 {
    let (words, rest) = bytes.as_chunks::<8>();
    let checksum = words.iter().fold(checksum, |checksum, word| {
        let word = u64::from_le_bytes(*word) ^ u64::from(checksum);
        // Seven zeros follow the first byte in the word, and none follow the last.
        let bytes_with_tables = word.to_le_bytes().into_iter().zip(TABLES.iter().rev());
        bytes_with_tables.fold(0, |sum, (byte, table)| sum ^ entry(table, byte))
    });
    let [table, ..] = &TABLES;
    rest.iter().fold(checksum, |checksum, byte| {
        let [low, ..] = checksum.to_le_bytes();
        checksum >> 8 ^ entry(table, low ^ byte)
    })
}

#[cfg(test)]
mod tests {
    use super::crc32c;

    #[test]
    fn the_checksum_of_the_standard_example_is_right() {
        assert_eq!(!crc32c(u32::MAX, b"123456789"), 0xe306_9283);
        assert_eq!(!crc32c(u32::MAX, &[0; 32]), 0x8a91_36aa);
        assert_eq!(!crc32c(crc32c(u32::MAX, b"1234"), b"56789"), 0xe306_9283);
    }
}
