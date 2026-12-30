//! The record of the pages that the guest writes to one range of its memory.
//!
//! The framework has no such record. While a range is recorded, the guest can therefore only read
//! it. The first write to a page causes an exit, which records the page and makes it writable.

use std::mem;
use std::ops::Range;

use kiln_units::ByteSize;

/// The size of a page in the record, which is that of [`WrittenRange`](kiln_memory::WrittenRange).
pub(crate) const PAGE: ByteSize = ByteSize::from_kib(4);

/// [`PAGE`] in bytes, as an integer.
const BYTES_IN_PAGE: u64 = PAGE.as_u64();

/// The number of pages for each word of a bitmap.
const PAGES_IN_WORD: u64 = 64;

/// The record of a range. The numbers of pages count from the start of the range.
#[derive(Debug)]
pub(crate) struct WriteLog {
    /// The pages that the guest has written since the last call of [`Self::take`].
    written: Vec<u64>,
    /// The pages that the guest can write. All of them are in `written`, but not the reverse: the
    /// guest can lose the access without a loss of the record.
    writable: Vec<u64>,
}

impl WriteLog {
    /// Returns an empty record for a range of this size, which the guest cannot write.
    pub(crate) fn new(size: ByteSize) -> Self {
        let pages = size.as_u64().div_ceil(BYTES_IN_PAGE);
        let words = ByteSize::from_bytes(pages.div_ceil(PAGES_IN_WORD)).as_usize();
        Self {
            written: vec![0; words],
            writable: vec![0; words],
        }
    }

    /// Returns whether the guest can write a page.
    pub(crate) fn is_writable(&self, page: u64) -> bool {
        let (word, bit) = place(page);
        self.writable.get(word).is_some_and(|word| word & bit != 0)
    }

    /// Records a write to a page, which the guest can write from now on.
    pub(crate) fn record(&mut self, page: u64) {
        let (index, bit) = place(page);
        for bitmap in [&mut self.written, &mut self.writable] {
            if let Some(word) = bitmap.get_mut(index) {
                *word |= bit;
            }
        }
    }

    /// Records that the guest cannot write any page, because the range has been mapped again.
    pub(crate) fn protected(&mut self) {
        self.writable.fill(0);
    }

    /// Returns the bitmap of the written pages, and the ranges of pages that the caller must
    /// protect before the guest continues. The record is empty afterwards.
    pub(crate) fn take(&mut self) -> (Vec<u64>, Vec<Range<u64>>) {
        let empty = vec![0; self.written.len()];
        let written = mem::replace(&mut self.written, empty);
        let writable = ranges(&self.writable);
        self.protected();
        (written, writable)
    }
}

/// Returns the page at this offset in a range.
pub(crate) fn page_at(offset: u64) -> u64 {
    offset / BYTES_IN_PAGE
}

/// Returns the index of the word of a page, and its bit there.
fn place(page: u64) -> (usize, u64) {
    let word = ByteSize::from_bytes(page / PAGES_IN_WORD).as_usize();
    (word, 1 << (page % PAGES_IN_WORD))
}

/// Returns the ranges of consecutive pages in a bitmap.
fn ranges(bitmap: &[u64]) -> Vec<Range<u64>> {
    let mut ranges: Vec<Range<u64>> = Vec::new();
    for (first, word) in (0_u64..).step_by(64).zip(bitmap) {
        let mut rest = *word;
        while rest != 0 {
            let page = first.saturating_add(rest.trailing_zeros().into());
            let end = page.saturating_add(1);
            match ranges.last_mut() {
                Some(last) if last.end == page => last.end = end,
                _ => ranges.push(page..end),
            }
            // Clears the lowest bit.
            rest &= rest.wrapping_sub(1);
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_page_remains_in_the_record_when_it_becomes_protected() {
        let mut log = WriteLog::new(ByteSize::from_kib(4 * 65));
        log.record(64);
        assert!(log.is_writable(64) && !log.is_writable(63));
        log.protected();
        assert!(!log.is_writable(64));
        log.record(1);
        let (written, writable) = log.take();
        assert_eq!(written, [0b10, 0b1]);
        assert_eq!(writable.into_iter().flatten().collect::<Vec<_>>(), [1]);
        assert!(!log.is_writable(1));
        assert_eq!(log.take(), (vec![0, 0], vec![]));
    }

    #[test]
    fn a_page_outside_of_the_range_is_ignored() {
        let mut log = WriteLog::new(ByteSize::from_kib(4));
        log.record(64);
        log.record(u64::MAX);
        assert!(!log.is_writable(64));
        assert_eq!(log.take(), (vec![0], vec![]));
    }

    proptest! {
        #[test]
        fn ranges_contain_exactly_the_pages(words in prop::collection::vec(
            prop_oneof![Just(0), Just(u64::MAX), any::<u64>()], 0..5,
        )) {
            let ranges = ranges(&words);
            for pair in ranges.windows(2) {
                prop_assert!(pair[0].end < pair[1].start, "adjacent ranges are one");
            }
            let found: BTreeSet<u64> = ranges.into_iter().flatten().collect();
            let bits = (0..).zip(&words).flat_map(|(index, word)| {
                (0..64).filter(move |bit| word >> bit & 1 == 1).map(move |bit| index * 64 + bit)
            });
            prop_assert_eq!(found, bits.collect::<BTreeSet<u64>>());
        }
    }
}
