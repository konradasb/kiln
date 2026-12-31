//! The missing ranges of a memory.
//!
//! Initially all memory except unplugged blocks is one missing range. A server can provide the
//! pages in any order.

use std::cmp::min;
use std::collections::BTreeMap;
use std::iter::once;
use std::ops::Range;

use kiln_memory_protocol::PIECE_SIZE;
use kiln_units::ByteSize;

/// The missing ranges.
#[derive(Debug)]
pub(super) struct MissingParts {
    /// The end of each range, by its start. No two ranges are adjacent.
    ends: BTreeMap<u64, u64>,
    /// The size of the complete memory.
    memory_size: u64,
}

impl MissingParts {
    /// Returns a memory of this size with these missing ranges, which must be in order.
    pub(super) fn of(memory_size: u64, ranges: impl IntoIterator<Item = Range<u64>>) -> Self {
        let mut ends: BTreeMap<u64, u64> = BTreeMap::new();
        for range in ranges.into_iter().filter(|range| !range.is_empty()) {
            match ends.last_entry() {
                Some(mut last) if *last.get() == range.start => *last.get_mut() = range.end,
                _ => drop(ends.insert(range.start, range.end)),
            }
        }
        Self { ends, memory_size }
    }

    /// Returns the size of the complete memory.
    pub(super) fn memory_size(&self) -> u64 {
        self.memory_size
    }

    /// Returns whether no range is missing.
    pub(super) fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// Returns the missing parts of a range, in order.
    pub(super) fn within(&self, range: &Range<u64>) -> impl Iterator<Item = Range<u64>> {
        // A missing range can start before this range and overlap it.
        let before = self.ends.range(..range.start).next_back();
        let others = self.ends.range(range.start..range.end.max(range.start));
        let range = range.clone();
        let parts = before.into_iter().chain(others);
        parts.filter_map(move |(start, end)| overlap(&(*start..*end), &range))
    }

    /// Returns the size of the missing parts of a range.
    pub(super) fn size_within(&self, range: &Range<u64>) -> ByteSize {
        let sizes = self.within(range);
        let sizes = sizes.map(|part| part.end.saturating_sub(part.start));
        ByteSize::from_bytes(sizes.fold(0, u64::saturating_add))
    }

    /// Returns whether a part of a range is missing.
    pub(super) fn has_some_of(&self, range: &Range<u64>) -> bool {
        self.within(range).next().is_some()
    }

    /// Returns the ranges without a missing part, in order. They consist of complete pieces, so
    /// their number is limited, and smaller present ranges are not included.
    pub(super) fn present_pieces(&self) -> impl Iterator<Item = Range<u64>> {
        let starts = once(0).chain(self.ends.values().copied());
        let ends = self.ends.keys().copied().chain(once(self.memory_size));
        starts.zip(ends).filter_map(|(start, end)| {
            let first = start.checked_next_multiple_of(PIECE_SIZE)?;
            // The last piece of the memory can be shorter.
            let last = if end == self.memory_size {
                end
            } else {
                end.saturating_sub(end % PIECE_SIZE)
            };
            (first < last).then_some(first..last)
        })
    }

    /// Marks a range as present.
    pub(super) fn remove(&mut self, range: &Range<u64>) {
        let removed: Vec<_> = self.within(range).collect();
        for part in removed {
            let whole = self.ends.range(..=part.start).next_back();
            let Some((start, end)) = whole.map(|(start, end)| (*start, *end)) else {
                continue;
            };
            self.ends.remove(&start);
            for rest in [start..part.start, part.end..end] {
                if !rest.is_empty() {
                    self.ends.insert(rest.start, rest.end);
                }
            }
        }
    }
}

/// Returns the intersection of two ranges, unless it is empty.
pub(super) fn overlap(one: &Range<u64>, other: &Range<u64>) -> Option<Range<u64>> {
    let both = one.start.max(other.start)..min(one.end, other.end);
    (!both.is_empty()).then_some(both)
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn present_ranges_consist_of_whole_pieces() {
        let size = 6 * PIECE_SIZE + 4096;
        let mut parts = MissingParts::of(size, once(0..size));
        assert_eq!(parts.present_pieces().count(), 0);
        parts.remove(&(PIECE_SIZE - 4096..3 * PIECE_SIZE + 4096));
        // This range contains no complete piece.
        parts.remove(&(4 * PIECE_SIZE + 4096..5 * PIECE_SIZE));
        parts.remove(&(6 * PIECE_SIZE..size));
        let present: Vec<_> = parts.present_pieces().collect();
        assert_eq!(present, [PIECE_SIZE..3 * PIECE_SIZE, 6 * PIECE_SIZE..size]);
        parts.remove(&(0..size));
        assert!(parts.present_pieces().eq(once(0..size)));
    }

    proptest! {
        #[test]
        fn it_is_like_a_list_of_all_positions(
            size in 0_u64..60,
            removed in vec((0_u64..70, 0_u64..30), 0..12),
            asked in (0_u64..70, 0_u64..30),
        ) {
            let mut parts = MissingParts::of(size, once(0..size));
            let mut list: Vec<_> = (0..size).collect();
            for (start, length) in removed {
                let range = start..start + length;
                parts.remove(&range);
                list.retain(|position| !range.contains(position));
            }
            let asked = asked.0..asked.0 + asked.1;
            let found: Vec<_> = parts.within(&asked).flatten().collect();
            prop_assert_eq!(parts.is_empty(), list.is_empty());
            prop_assert_eq!(parts.has_some_of(&asked), !found.is_empty());
            list.retain(|position| asked.contains(position));
            prop_assert_eq!(parts.size_within(&asked).as_u64(), u64::try_from(list.len()).unwrap());
            prop_assert_eq!(found, list);
        }
    }
}
