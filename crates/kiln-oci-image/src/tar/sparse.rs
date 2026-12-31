//! Sparse files: the archive contains only the parts of a file that are not holes, and a map with
//! the positions of these parts.

use super::pax::decimal;
use super::{BLOCK_SIZE, TarError, header};
use crate::limits::MAX_SPARSE_SEGMENTS;

/// The size of a segment in a header of GNU tar: two numbers with 12 bytes each.
const GNU_SEGMENT_SIZE: usize = 24;

/// A part of a file that is in the archive.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Segment {
    /// The position in the file.
    pub(crate) offset: u64,
    /// The length.
    pub(crate) length: u64,
}

/// The parts of a file that are in the archive. They are in ascending order, are not empty, do not
/// overlap, and are inside of the file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SparseMap {
    /// The parts.
    segments: Vec<Segment>,
    /// The size of the file, including the holes.
    size: u64,
}

impl SparseMap {
    /// Returns the map of a file without holes.
    pub(crate) fn whole(size: u64) -> Result<Self, TarError> {
        let segment = Segment {
            offset: 0,
            length: size,
        };
        Self::new(vec![segment], size, size)
    }

    /// Checks a map from an archive that contains `stored` bytes of the file.
    pub(crate) fn new(
        mut segments: Vec<Segment>,
        size: u64,
        stored: u64,
    ) -> Result<Self, TarError> {
        let mut end = 0;
        let mut sum = 0_u64;
        for segment in &segments {
            let next = segment.offset.checked_add(segment.length);
            if segment.offset < end || next.is_none_or(|next| next > size) {
                return Err(TarError::SparseMap);
            }
            // The segments do not overlap, so the sum is at most the size.
            sum = sum.saturating_add(segment.length);
            end = next.unwrap_or(size);
        }
        if sum != stored {
            return Err(TarError::SparseMap);
        }
        segments.retain(|segment| segment.length > 0);
        Ok(Self { segments, size })
    }

    /// Returns the parts.
    pub(crate) fn segments(&self) -> &[Segment] {
        &self.segments
    }

    /// Returns the size of the file, including the holes.
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    /// Returns whether the archive contains the whole file without a hole.
    pub(crate) fn is_whole(&self) -> bool {
        self.segments.len() <= 1
            && self.segments.first().map_or(0, |segment| segment.length) == self.size
    }
}

/// The properties of a sparse file in pax records.
#[derive(Debug, Default)]
pub(super) struct PaxSparse {
    /// The path of the file. The other paths of the entry can be placeholders, for programs without
    /// support for sparse files.
    pub(super) path: Option<Vec<u8>>,
    /// The size of the file, including the holes.
    pub(super) size: u64,
    /// The parts that the records contain.
    pub(super) map: Vec<Segment>,
    /// The position of a part whose length is not known yet.
    pub(super) offset: Option<u64>,
    /// Whether the map is in the content of the file, and not in the records.
    pub(super) is_map_in_content: bool,
}

impl PaxSparse {
    /// Returns the parts, unless the map is in the content.
    pub(super) fn segments(&self) -> Option<Vec<Segment>> {
        (!self.is_map_in_content).then(|| self.map.clone())
    }
}

/// Adds the segments in a header of GNU tar, or in the blocks after it. Returns whether another
/// block follows.
pub(super) fn add_gnu_segments(part: &[u8], segments: &mut Vec<Segment>) -> Result<bool, TarError> {
    let (fields, end) = part.as_chunks::<GNU_SEGMENT_SIZE>();
    for field in fields {
        let (offset, length) = field.split_at(12);
        if offset.first() == Some(&0) {
            // The rest of the list is empty.
            break;
        }
        segments.push(Segment {
            offset: header::number(offset, "sparse")?,
            length: header::number(length, "sparse")?,
        });
    }
    if segments.len() > MAX_SPARSE_SEGMENTS {
        return Err(TarError::SparseMap);
    }
    Ok(end.first().is_some_and(|flag| *flag != 0))
}

/// Combines numbers to segments.
pub(super) fn pairs(numbers: &[u64]) -> Result<Vec<Segment>, TarError> {
    let (pairs, []) = numbers.as_chunks::<2>() else {
        return Err(TarError::SparseMap);
    };
    let segments = pairs.iter().map(|[offset, length]| Segment {
        offset: *offset,
        length: *length,
    });
    Ok(segments.collect())
}

/// A reader of the map in the content of a file. The map consists of decimal numbers in separate
/// lines: the number of segments, and then the offset and the length of each.
#[derive(Debug, Default)]
pub(super) struct DecimalNumbers {
    /// The start of a number that continues in the next block.
    line: Vec<u8>,
    /// The numbers so far, without the first one.
    numbers: Vec<u64>,
    /// The number of numbers after the first one.
    expected: Option<usize>,
}

impl DecimalNumbers {
    /// Adds a block. Returns the segments if the map is complete. The rest of the block is padding.
    pub(super) fn add(
        &mut self,
        block: &[u8; BLOCK_SIZE],
    ) -> Result<Option<Vec<Segment>>, TarError> {
        for byte in block {
            if *byte != b'\n' {
                self.line.push(*byte);
                continue;
            }
            let number = decimal(&self.line).ok_or(TarError::SparseMap)?;
            self.line.clear();
            match self.expected {
                None => {
                    let count = usize::try_from(number).ok();
                    let count = count.filter(|count| *count <= MAX_SPARSE_SEGMENTS);
                    let count = count.ok_or(TarError::SparseMap)?;
                    self.expected = count.checked_mul(2);
                }
                Some(_) => self.numbers.push(number),
            }
            if self.expected == Some(self.numbers.len()) {
                return pairs(&self.numbers).map(Some);
            }
        }
        // A number has at most 20 digits.
        if self.line.len() > 20 {
            return Err(TarError::SparseMap);
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the result of a map with these segments.
    fn map(segments: &[(u64, u64)], size: u64, stored: u64) -> Result<SparseMap, TarError> {
        let segments = segments.iter().map(|(offset, length)| Segment {
            offset: *offset,
            length: *length,
        });
        SparseMap::new(segments.collect(), size, stored)
    }

    #[test]
    fn a_map_is_checked() {
        let valid = map(&[(0, 10), (10, 0), (512, 5), (600, 0)], 600, 15).unwrap();
        assert_eq!(valid.segments().len(), 2);
        assert_eq!(valid.size(), 600);
        for (segments, size, stored) in [
            (&[(0, 10), (5, 10)][..], 100, 20),
            (&[(10, 10), (0, 5)], 100, 15),
            (&[(90, 11)], 100, 11),
            (&[(0, 10)], 100, 11),
            (&[(u64::MAX, 2)], u64::MAX, 2),
        ] {
            map(segments, size, stored).unwrap_err();
        }
    }

    #[test]
    fn a_map_can_continue_in_the_next_block() {
        let mut numbers = DecimalNumbers::default();
        let mut text = b"100\n".to_vec();
        for number in 0..100 {
            text.extend(format!("{}\n10\n", 1000 + 512 * number).bytes());
        }
        text.resize(text.len().next_multiple_of(BLOCK_SIZE), 0);
        let (blocks, []) = text.as_chunks::<BLOCK_SIZE>() else {
            panic!("the text is padded");
        };
        assert_eq!(blocks.len(), 2);
        assert_eq!(numbers.add(&blocks[0]).unwrap(), None);
        let segments = numbers.add(&blocks[1]).unwrap().unwrap();
        assert_eq!(segments.len(), 100);
        assert_eq!(segments[99].offset, 1000 + 512 * 99);
    }
}
