//! The page map of an incremental snapshot.

use std::ops::Range;

use thiserror::Error;

/// The number of pages per word.
const PAGES_IN_WORD: u64 = 64;

/// The size of a word in the file, in bytes.
const BYTES_IN_WORD: usize = 8;

/// A set of guest pages. Page 0 is the first page in the memory file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageSet {
    /// The bitmap. The least significant bit of the first word represents page 0. The bits after
    /// the last page are 0.
    words: Vec<u64>,
    /// The number of pages of the guest.
    page_count: u64,
}

/// Consecutive pages that are all in a set, or all missing from it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Run {
    /// Whether the pages are in the set.
    pub(crate) is_present: bool,
    /// The page after the last one.
    pub(crate) end: u64,
}

/// Reasons why a page map is invalid.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum PageSetError {
    /// The size does not match the number of pages.
    #[error("the size of the page map does not match the size of guest memory")]
    WrongLength,
    /// The map contains pages beyond the end of guest memory.
    #[error("the page map contains pages beyond the end of guest memory")]
    BeyondEnd,
}

impl PageSet {
    /// Returns an empty set for a guest with this many pages.
    #[must_use]
    pub fn new(page_count: u64) -> Self {
        let words = usize::try_from(page_count.div_ceil(PAGES_IN_WORD)).unwrap_or(usize::MAX);
        Self {
            words: vec![0; words],
            page_count,
        }
    }

    /// Returns the size of the page map file for a guest with this many pages.
    #[must_use]
    pub const fn file_size(page_count: u64) -> u64 {
        page_count.div_ceil(8)
    }

    /// Parses the content of a page map file.
    ///
    /// # Errors
    ///
    /// Fails if the content is invalid for a guest with this many pages.
    pub fn from_bytes(bytes: &[u8], page_count: u64) -> Result<Self, PageSetError> {
        if u64::try_from(bytes.len()) != Ok(Self::file_size(page_count)) {
            return Err(PageSetError::WrongLength);
        }
        let words = bytes.chunks(BYTES_IN_WORD).map(|chunk| {
            let mut word = [0; BYTES_IN_WORD];
            for (to, from) in word.iter_mut().zip(chunk) {
                *to = *from;
            }
            u64::from_le_bytes(word)
        });
        let set = Self {
            words: words.collect(),
            page_count,
        };
        let used = page_count % PAGES_IN_WORD;
        let last = set.words.last().copied().unwrap_or(0);
        if used != 0 && last >> used != 0 {
            return Err(PageSetError::BeyondEnd);
        }
        Ok(set)
    }

    /// Returns the content of the page map file.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let bytes = self.words.iter().flat_map(|word| word.to_le_bytes());
        let size = usize::try_from(Self::file_size(self.page_count));
        bytes.take(size.unwrap_or(usize::MAX)).collect()
    }

    /// Returns the number of pages of the guest.
    #[must_use]
    pub fn page_count(&self) -> u64 {
        self.page_count
    }

    /// Returns the number of pages in the set.
    #[must_use]
    pub fn count(&self) -> u64 {
        let counts = self.words.iter().map(|word| u64::from(word.count_ones()));
        counts.fold(0, u64::saturating_add)
    }

    /// Adds a page. Pages beyond the end of guest memory are ignored.
    pub fn insert(&mut self, page: u64) {
        if page < self.page_count
            && let Some(word) = word_index(page).and_then(|index| self.words.get_mut(index))
        {
            *word |= 1 << (page % PAGES_IN_WORD);
        }
    }

    /// Adds all pages of another set for the same guest.
    pub fn insert_all(&mut self, other: &Self) {
        for (word, added) in self.words.iter_mut().zip(&other.words) {
            *word |= added;
        }
    }

    /// Adds a range of pages. Pages beyond the end of guest memory are ignored.
    pub fn insert_range(&mut self, pages: Range<u64>) {
        let end = pages.end.min(self.page_count);
        let first = word_index(pages.start).unwrap_or(usize::MAX);
        let words = self.words.get_mut(first..).unwrap_or_default();
        // The first page of each word.
        let starts =
            (pages.start / PAGES_IN_WORD..).map(|index| index.saturating_mul(PAGES_IN_WORD));
        for (start, word) in starts.zip(words) {
            // A mask of the bits below a page, or of all bits if the page is in a later word.
            let below = |page: u64| {
                let count = page.saturating_sub(start).min(PAGES_IN_WORD);
                let mask = u32::try_from(count)
                    .ok()
                    .and_then(|count| 1_u64.checked_shl(count));
                mask.map_or(u64::MAX, |bit| bit.wrapping_sub(1))
            };
            if start >= end {
                break;
            }
            *word |= below(end) & !below(pages.start);
        }
    }

    /// Removes all pages of another set for the same guest.
    pub fn remove_all(&mut self, other: &Self) {
        for (word, removed) in self.words.iter_mut().zip(&other.words) {
            *word &= !removed;
        }
    }

    /// Adds the pages of a bitmap with the same bit order, whose first bit represents `first_page`.
    pub fn insert_bitmap(&mut self, first_page: u64, bitmap: &[u64]) {
        let starts = (0..).map(|index: u64| index.saturating_mul(PAGES_IN_WORD));
        for (start, mut rest) in starts.zip(bitmap.iter().copied()) {
            let start = first_page.saturating_add(start);
            while rest != 0 {
                self.insert(start.saturating_add(rest.trailing_zeros().into()));
                // Clear the lowest set bit.
                rest &= rest.wrapping_sub(1);
            }
        }
    }

    /// Returns whether the set contains a page.
    #[must_use]
    pub fn contains(&self, page: u64) -> bool {
        let word = word_index(page).and_then(|index| self.words.get(index));
        word.is_some_and(|word| word >> (page % PAGES_IN_WORD) & 1 == 1)
    }

    /// Returns the first page of a range that is in the set.
    pub(crate) fn next_present(&self, pages: Range<u64>) -> Option<u64> {
        self.next_bit(pages, |word| word)
    }

    /// Returns the first page of a range that is not in the set.
    fn next_absent(&self, pages: Range<u64>) -> Option<u64> {
        self.next_bit(pages, |word| !word)
    }

    /// Returns the run at the start of a range of pages.
    pub(crate) fn run(&self, pages: Range<u64>) -> Run {
        let is_present = self.contains(pages.start);
        let end = pages.end;
        let next = if is_present {
            self.next_absent(pages)
        } else {
            self.next_present(pages)
        };
        Run {
            is_present,
            end: next.unwrap_or(end),
        }
    }

    /// Returns the pages as ranges, in ascending order and with maximum length.
    pub fn ranges(&self) -> impl Iterator<Item = Range<u64>> {
        let mut next = 0;
        std::iter::from_fn(move || {
            let start = self.next_present(next..self.page_count)?;
            let end = self.next_absent(start..self.page_count);
            next = end.unwrap_or(self.page_count);
            Some(start..next)
        })
    }

    /// Returns the first page of a range whose bit is set after `view` was applied to each word.
    /// The search ends with the range, because the map of a large guest has millions of words.
    fn next_bit(&self, pages: Range<u64>, view: impl Fn(u64) -> u64) -> Option<u64> {
        let first = word_index(pages.start)?;
        let count = word_index(pages.end)?.saturating_add(1);
        let mut mask = u64::MAX << (pages.start % PAGES_IN_WORD);
        for (index, word) in self.words.iter().enumerate().take(count).skip(first) {
            let bits = view(*word) & mask;
            if bits != 0 {
                let start = u64::try_from(index).ok()?.checked_mul(PAGES_IN_WORD)?;
                let page = start.checked_add(bits.trailing_zeros().into())?;
                return (page < pages.end).then_some(page);
            }
            mask = u64::MAX;
        }
        None
    }
}

/// Returns the index of the word with the bit of a page.
fn word_index(page: u64) -> Option<usize> {
    usize::try_from(page / PAGES_IN_WORD).ok()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::{Duration, Instant};

    use proptest::prelude::*;

    use super::*;

    #[test]
    fn the_first_page_is_the_lowest_bit() {
        let mut pages = PageSet::new(12);
        for page in [0, 3, 8, 11, 12, u64::MAX] {
            pages.insert(page);
        }
        // The page in this bitmap has no number, and does not become page 1.
        pages.insert_bitmap(u64::MAX - 1, &[0b1000]);
        assert_eq!(pages.to_bytes(), [0b1001, 0b1001]);
        assert_eq!((pages.page_count(), pages.count()), (12, 4));
    }

    #[test]
    fn a_range_at_the_end_of_a_large_guest_takes_no_longer() {
        // A guest with 64 GiB can report this many separate pages as free.
        let page_count = 1 << 24;
        let mut set = PageSet::new(page_count);
        let start = Instant::now();
        for page in (0..1 << 16).map(|index| page_count - 1 - 2 * index) {
            set.insert_range(page..page + 1);
        }
        // A search from the first word would take several seconds.
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(set.count(), 1 << 16);
    }

    #[test]
    fn a_map_must_match_the_size_of_guest_memory() {
        let error = |bytes: &[u8]| PageSet::from_bytes(bytes, 12).unwrap_err();
        assert_eq!(error(&[0]), PageSetError::WrongLength);
        assert_eq!(error(&[0, 0, 0]), PageSetError::WrongLength);
        assert_eq!(error(&[0, 0b1_0000]), PageSetError::BeyondEnd);
    }

    proptest! {
        #[test]
        fn ranges_contain_each_page_once(
            pages in prop::collection::btree_set(0_u64..200, 0..200),
            page_count in 200_u64..300,
        ) {
            let mut set = PageSet::new(page_count);
            for page in &pages {
                set.insert(*page);
            }
            let ranges: Vec<_> = set.ranges().collect();
            // Adjacent ranges would not have maximum length.
            prop_assert!(ranges.windows(2).all(|pair| pair[0].end < pair[1].start));
            let found: BTreeSet<_> = ranges.into_iter().flatten().collect();
            prop_assert_eq!(&found, &pages);
            let read = PageSet::from_bytes(&set.to_bytes(), page_count);
            prop_assert_eq!(read, Ok(set));
        }

        #[test]
        fn a_set_adds_and_removes_the_pages_of_another(
            pages in prop::collection::btree_set(0_u64..200, 0..100),
            others in prop::collection::btree_set(0_u64..200, 0..100),
        ) {
            let set_of = |pages: &BTreeSet<u64>| {
                let mut set = PageSet::new(200);
                for page in pages {
                    set.insert(*page);
                }
                set
            };
            let mut set = set_of(&pages);
            set.insert_all(&set_of(&others));
            prop_assert_eq!(set, set_of(&pages.union(&others).copied().collect()));
            let mut set = set_of(&pages);
            set.remove_all(&set_of(&others));
            prop_assert_eq!(set, set_of(&pages.difference(&others).copied().collect()));
        }

        #[test]
        fn a_range_adds_its_pages(start in 0_u64..300, end in 0_u64..400) {
            let mut set = PageSet::new(300);
            set.insert(7);
            set.insert_range(start..end);
            for page in 0..300 {
                prop_assert_eq!(set.contains(page), page == 7 || (start..end).contains(&page));
            }
            prop_assert_eq!(set.next_present(300..u64::MAX), None);
        }

        #[test]
        fn a_bitmap_adds_its_pages(
            words in prop::collection::vec(any::<u64>(), 0..4),
            first_page in 0_u64..200,
        ) {
            let mut set = PageSet::new(300);
            set.insert(7);
            set.insert_bitmap(first_page, &words);
            for page in 0_u64..300 {
                let bit = page.checked_sub(first_page).and_then(|bit| {
                    let word = words.get(usize::try_from(bit / 64).unwrap())?;
                    Some(word >> (bit % 64) & 1 == 1)
                });
                prop_assert_eq!(set.contains(page), page == 7 || bit == Some(true));
            }
            prop_assert_eq!(set.next_present(300..u64::MAX), None);
        }
    }
}
