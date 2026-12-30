//! A core file that arrives as a stream.
//!
//! A core file has no mark at its end, and an interrupted connection looks like the end of the
//! file. The index contains the size of the file.

use crate::{HEADER_SIZE, SEGMENT_SIZE, kernel_note};

/// The offset of the number of segments in the header.
const COUNT_OFFSET: usize = 56;
/// The offset of the position of a segment in its entry.
const POSITION_OFFSET: usize = 8;
/// The offset of the size of a segment in its entry.
const SIZE_OFFSET: usize = 32;

/// Counts the bytes of a core file, and reads its index.
#[derive(Clone, Debug, Default)]
pub struct ReceivedSize {
    /// The first bytes, up to the end of the index.
    start: Vec<u8>,
    /// The number of bytes.
    count: u64,
}

impl ReceivedSize {
    /// Records the next bytes of the file.
    pub fn add(&mut self, bytes: &[u8]) {
        self.count = self
            .count
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        // The header contains the size of the table, and the table contains the size of the notes,
        // hence the three steps.
        let mut rest = bytes;
        for _ in 0..3 {
            let needed = self.known_end();
            let missing = needed.saturating_sub(self.start.len());
            let (taken, after) = rest.split_at(missing.min(rest.len()));
            self.start.extend(taken);
            rest = after;
        }
    }

    /// Returns whether all bytes of the file have been recorded.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.expected().is_some_and(|size| size == self.count)
    }

    /// Returns the description of the Linux kernel, if the index has arrived and contains it.
    #[must_use]
    pub fn kernel_note(&self) -> Option<&[u8]> {
        // The note begins at a multiple of 4 bytes in the index.
        let index = self.start.get(HEADER_SIZE..self.index_end()?)?;
        (0..index.len())
            .step_by(4)
            .find_map(|offset| kernel_note(index.get(offset..)?))
    }

    /// Returns the known part of the index: up to the end of the header, the table or the notes.
    fn known_end(&self) -> usize {
        let end = self.table_end();
        let end = end.map(|table_end| self.index_end().unwrap_or(table_end));
        end.unwrap_or(HEADER_SIZE)
    }

    /// Returns the end of the table, or `None` before the end of the header or for another format.
    fn table_end(&self) -> Option<usize> {
        let header = self.start.get(..HEADER_SIZE)?;
        if !header.starts_with(b"\x7fELF") {
            return None;
        }
        let count = u16::from_le_bytes(*header.get(COUNT_OFFSET..)?.first_chunk()?);
        let size = usize::from(count).checked_mul(SEGMENT_SIZE.into())?;
        HEADER_SIZE.checked_add(size)
    }

    /// Returns the entries of the table.
    fn table(&self) -> Option<impl Iterator<Item = &[u8]>> {
        let table = self.start.get(HEADER_SIZE..self.table_end()?)?;
        Some(table.chunks_exact(SEGMENT_SIZE.into()))
    }

    /// Returns the end of the notes, which are the first segment, or `None` before the end of the
    /// table.
    fn index_end(&self) -> Option<usize> {
        /// The maximum size of the start. A table with all possible entries and the registers of
        /// many CPUs is smaller.
        const MAX_SIZE: usize = 16 << 20;
        let end = usize::try_from(end_of(self.table()?.next()?)?).ok()?;
        (end <= MAX_SIZE).then_some(end)
    }

    /// Returns the size of the file according to its index.
    fn expected(&self) -> Option<u64> {
        self.table()?.map(end_of).max()?
    }
}

/// Returns the end of a segment in the file.
fn end_of(entry: &[u8]) -> Option<u64> {
    number(entry, POSITION_OFFSET)?.checked_add(number(entry, SIZE_OFFSET)?)
}

/// Returns the 64-bit number at this offset.
fn number(bytes: &[u8], offset: usize) -> Option<u64> {
    let bytes = bytes.get(offset..)?.first_chunk()?;
    Some(u64::from_le_bytes(*bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_start_of_a_file_is_kept() {
        let table_end = HEADER_SIZE + usize::from(SEGMENT_SIZE);
        let mut index = vec![0; table_end];
        index[..4].copy_from_slice(b"\x7fELF");
        index[COUNT_OFFSET] = 1;
        // The end of the notes is before the end of the table, or far beyond it.
        for size in [0, 1_u64 << 40] {
            let offset = HEADER_SIZE + SIZE_OFFSET;
            index[offset..offset + 8].copy_from_slice(&size.to_le_bytes());
            let mut received = ReceivedSize::default();
            received.add(&index);
            received.add(&[0; 4096]);
            assert_eq!(received.start.len(), table_end, "{size}");
        }
    }
}
