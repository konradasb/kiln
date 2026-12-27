//! The bitmap of the sectors in an overlay.
//!
//! The map has one bit per sector, and not per larger block. A write is therefore never smaller
//! than the granularity of the map. Writes never require a copy from the base, and never wait for
//! each other. Pages without set bits are not stored, so the map needs 4 KiB of memory for each 16
//! MiB region of the disk with written sectors.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;

use zerocopy::little_endian::U64;

use crate::layout::SECTORS_IN_PAGE;

/// The number of sectors per word.
const SECTORS_IN_WORD: u64 = 64;

/// The number of words per page.
const WORDS_IN_PAGE: usize = 512;

/// A map page in the format of the file. The least significant bit of the first word represents the
/// first sector.
pub type MapPage = [U64; WORDS_IN_PAGE];

/// Consecutive sectors that are either all present in a map, or all absent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Stretch {
    /// Whether the sectors are present.
    pub(crate) is_present: bool,
    /// The first sector after the stretch.
    pub(crate) end: u64,
}

/// The map. Clones share their pages until one of them changes a page.
#[derive(Clone, Debug, Default)]
pub(crate) struct SectorMap {
    /// The pages with at least one set bit, by index. A page that is being written to the file is
    /// shared, so a concurrent change creates a copy.
    pages: BTreeMap<u64, Arc<MapPage>>,
    /// The indices of the pages that differ from the file.
    changed: BTreeSet<u64>,
}

impl SectorMap {
    /// Returns an empty page.
    pub(crate) fn empty_page() -> MapPage {
        [U64::ZERO; WORDS_IN_PAGE]
    }

    /// Adds a page from the file, unless it is empty.
    pub(crate) fn add_page(&mut self, index: u64, page: Arc<MapPage>) {
        if page.iter().any(|word| *word != 0) {
            self.pages.insert(index, page);
        }
    }

    /// Returns whether the map contains no sectors.
    pub(crate) fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// Returns whether the first sector is present, and the end of the sectors with the same state.
    pub(crate) fn stretch(&self, sectors: Range<u64>) -> Stretch {
        let is_present = self.contains(sectors.start);
        Stretch {
            is_present,
            end: self.end_of_run(sectors, is_present),
        }
    }

    /// Adds sectors.
    pub(crate) fn insert(&mut self, sectors: Range<u64>) {
        let mut next = sectors.start;
        while next < sectors.end {
            let index = next / SECTORS_IN_PAGE;
            let start = index.saturating_mul(SECTORS_IN_PAGE);
            let end = start.saturating_add(SECTORS_IN_PAGE).min(sectors.end);
            // Most writes overwrite sectors that are already present.
            if self.end_of_run(next..end, true) < end {
                let page = self.pages.entry(index);
                let page = page.or_insert_with(|| Arc::new(Self::empty_page()));
                let bits = next.saturating_sub(start)..end.saturating_sub(start);
                set_bits(Arc::make_mut(page), bits);
                self.changed.insert(index);
            }
            next = end;
        }
    }

    /// Adds all sectors of another map.
    pub(crate) fn insert_all(&mut self, other: &Self) {
        for (index, page) in &other.pages {
            let own = self.pages.entry(*index);
            let own = Arc::make_mut(own.or_insert_with(|| Arc::new(Self::empty_page())));
            for (word, other) in own.iter_mut().zip(page.iter()) {
                *word |= *other;
            }
            self.changed.insert(*index);
        }
    }

    /// Removes sectors.
    pub(crate) fn remove(&mut self, sectors: Range<u64>) {
        let mut next = sectors.start;
        while next < sectors.end {
            let index = next / SECTORS_IN_PAGE;
            let start = index.saturating_mul(SECTORS_IN_PAGE);
            let end = start.saturating_add(SECTORS_IN_PAGE).min(sectors.end);
            if let Some(page) = self.pages.get_mut(&index) {
                let bits = next.saturating_sub(start)..end.saturating_sub(start);
                let page = Arc::make_mut(page);
                for_each_word(bits, |word, ones| {
                    if let Some(word) = page.get_mut(word) {
                        *word &= U64::new(!ones);
                    }
                });
                if page.iter().all(|word| *word == 0) {
                    self.pages.remove(&index);
                }
                self.changed.insert(index);
            }
            next = end;
        }
    }

    /// Returns the sectors that are in both maps.
    pub(crate) fn intersection(&self, other: &Self) -> Self {
        let mut both = Self::default();
        for (index, page) in &self.pages {
            if let Some(other) = other.pages.get(index) {
                let mut page = **page;
                for (word, other) in page.iter_mut().zip(other.iter()) {
                    *word &= *other;
                }
                both.add_page(*index, Arc::new(page));
            }
        }
        both
    }

    /// Returns the first consecutive sectors that are present, starting at `from`. The result ends
    /// at a page boundary at the latest, even if the next page continues the run.
    pub(crate) fn next_run(&self, from: u64) -> Option<Range<u64>> {
        let mut pages = self.pages.range(from / SECTORS_IN_PAGE..);
        pages.find_map(|(index, _)| {
            let start = index.saturating_mul(SECTORS_IN_PAGE);
            let end = start.saturating_add(SECTORS_IN_PAGE);
            let first = self.end_of_run(start.max(from)..end, false);
            (first < end).then(|| first..self.end_of_run(first..end, true))
        })
    }

    /// Returns the end of the last sector in the map, or 0 if the map is empty.
    pub(crate) fn end(&self) -> u64 {
        let Some((index, page)) = self.pages.last_key_value() else {
            return 0;
        };
        let mut end = index.saturating_add(1).saturating_mul(SECTORS_IN_PAGE);
        for word in page.iter().rev() {
            end = end.saturating_sub(word.get().leading_zeros().into());
            if *word != 0 {
                break;
            }
        }
        end
    }

    /// Returns the number of sectors in the map.
    pub(crate) fn count(&self) -> u64 {
        let words = self.pages.values().flat_map(|page| page.iter());
        words.fold(0, |sum, word| {
            sum.saturating_add(u64::from(word.get().count_ones()))
        })
    }

    /// Returns all pages with at least one set bit, with their indices.
    pub(crate) fn pages(&self) -> impl Iterator<Item = (u64, &MapPage)> {
        self.pages.iter().map(|(index, page)| (*index, &**page))
    }

    /// Returns whether the map differs from the file.
    pub(crate) fn has_changes(&self) -> bool {
        !self.changed.is_empty()
    }

    /// Returns the pages to write to the file, and marks them as written.
    pub(crate) fn take_changed(&mut self) -> Vec<(u64, Arc<MapPage>)> {
        let changed = std::mem::take(&mut self.changed).into_iter();
        let page = |index| Some((index, Arc::clone(self.pages.get(&index)?)));
        changed.filter_map(page).collect()
    }

    /// Marks pages as not written, after a failed commit.
    pub(crate) fn mark_changed(&mut self, indices: impl IntoIterator<Item = u64>) {
        self.changed.extend(indices);
    }

    /// Returns whether a sector is present.
    fn contains(&self, sector: u64) -> bool {
        self.word(sector) >> (sector % SECTORS_IN_WORD) & 1 == 1
    }

    /// Returns the first sector in the range whose state differs from `is_present`, or the end of
    /// the range.
    fn end_of_run(&self, sectors: Range<u64>, is_present: bool) -> u64 {
        let mut next = sectors.start;
        while next < sectors.end {
            let index = next / SECTORS_IN_PAGE;
            if !is_present && !self.pages.contains_key(&index) {
                // Skip all absent pages at once, because a disk can have millions of them.
                let Some((index, _)) = self.pages.range(index..).next() else {
                    break;
                };
                next = index.saturating_mul(SECTORS_IN_PAGE);
                continue;
            }
            let word = self.word(next);
            let different = if is_present { !word } else { word };
            // Ignore the bits before `next`.
            let different = different & (u64::MAX << (next % SECTORS_IN_WORD));
            let start = next.saturating_sub(next % SECTORS_IN_WORD);
            if different != 0 {
                let first = start.saturating_add(different.trailing_zeros().into());
                return first.min(sectors.end);
            }
            next = start.saturating_add(SECTORS_IN_WORD);
        }
        sectors.end
    }

    /// Returns the word that contains the bit of a sector.
    fn word(&self, sector: u64) -> u64 {
        let page = self.pages.get(&(sector / SECTORS_IN_PAGE));
        let word = page.and_then(|page| page.get(word_index(sector % SECTORS_IN_PAGE)));
        word.map_or(0, |word| word.get())
    }
}

/// Returns the index of the word that contains a bit of a page.
fn word_index(bit: u64) -> usize {
    // The conversion cannot fail, because a page has only 32,768 bits.
    usize::try_from(bit / SECTORS_IN_WORD).unwrap_or(usize::MAX)
}

/// Sets bits of a page.
fn set_bits(page: &mut MapPage, bits: Range<u64>) {
    for_each_word(bits, |word, ones| {
        if let Some(word) = page.get_mut(word) {
            *word |= U64::new(ones);
        }
    });
}

/// Calls `visit` for each word that contains bits of the range, with the index of the word and a
/// mask of these bits.
fn for_each_word(bits: Range<u64>, mut visit: impl FnMut(usize, u64)) {
    let mut next = bits.start;
    while next < bits.end {
        let offset = next % SECTORS_IN_WORD;
        let left = bits.end.saturating_sub(next);
        // The low `left` bits, or all bits if the range continues after the word.
        let ones = match 1_u64.checked_shl(u32::try_from(left).unwrap_or(u32::MAX)) {
            Some(end) => end.saturating_sub(1),
            None => u64::MAX,
        };
        visit(word_index(next), ones << offset);
        next = next.saturating_add(SECTORS_IN_WORD.saturating_sub(offset));
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// The disk size in the tests, which is slightly more than two pages.
    const COUNT: u64 = 2 * SECTORS_IN_PAGE + 100;

    /// Generates ranges near word and page boundaries, and arbitrary ones.
    fn ranges() -> impl Strategy<Value = Range<u64>> {
        let start = prop_oneof![
            0..200_u64,
            SECTORS_IN_PAGE - 100..SECTORS_IN_PAGE + 100,
            0..COUNT
        ];
        (start, 1..300_u64).prop_map(|(start, size)| start..(start + size).min(COUNT))
    }

    #[test]
    fn a_page_is_changed_only_by_new_sectors() {
        let mut map = SectorMap::default();
        map.insert(10..20);
        map.insert(SECTORS_IN_PAGE - 1..SECTORS_IN_PAGE + 1);
        let changed = map.take_changed();
        assert_eq!(
            changed.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
            [0, 1]
        );
        assert_eq!(changed[0].1[0], 0b1111_1111_1100_0000_0000);
        map.insert(12..15);
        assert_eq!(map.take_changed().len(), 0);
        // A page that is being written does not change.
        map.insert(20..21);
        assert_eq!(changed[0].1[0], 0b1111_1111_1100_0000_0000);
        assert_eq!(map.take_changed()[0].1[0], 0b1_1111_1111_1100_0000_0000);
        map.mark_changed([1]);
        assert_eq!(map.take_changed()[0].0, 1);
    }

    proptest! {
        #[test]
        fn removal_and_intersection_match_those_of_sets(
            inserted in prop::collection::vec(ranges(), 0..20),
            others in prop::collection::vec(ranges(), 0..20),
        ) {
            let (mut map, mut other) = (SectorMap::default(), SectorMap::default());
            inserted.iter().cloned().for_each(|range| map.insert(range));
            others.iter().cloned().for_each(|range| other.insert(range));
            let both = map.intersection(&other);
            let mut rest = map.clone();
            others.iter().cloned().for_each(|range| rest.remove(range));
            for sector in 0..COUNT {
                let (is_in, is_in_other) = (map.contains(sector), other.contains(sector));
                prop_assert_eq!(both.contains(sector), is_in && is_in_other);
                prop_assert_eq!(rest.contains(sector), is_in && !is_in_other);
            }
            // The search for runs relies on the absence of empty pages.
            for map in [both, rest] {
                prop_assert_eq!(map.is_empty(), map.count() == 0);
                prop_assert_eq!(map.is_empty(), map.next_run(0).is_none());
            }
        }

        #[test]
        fn a_map_is_a_set_of_sectors(
            inserted in prop::collection::vec(ranges(), 0..20),
            asked in prop::collection::vec(ranges(), 1..20),
        ) {
            let mut map = SectorMap::default();
            let mut expected = vec![false; usize::try_from(COUNT)?];
            for range in inserted {
                expected[usize::try_from(range.start)?..usize::try_from(range.end)?].fill(true);
                map.insert(range);
            }
            for range in asked {
                let stretch = map.stretch(range.clone());
                let sectors = &expected[usize::try_from(range.start)?..usize::try_from(range.end)?];
                let count = sectors.iter().take_while(|is_in| **is_in == sectors[0]).count();
                prop_assert_eq!(stretch.end, range.start + u64::try_from(count)?);
                prop_assert_eq!(stretch.is_present, sectors[0]);
            }
            let last = expected.iter().rposition(|is_in| *is_in);
            prop_assert_eq!(map.end(), last.map_or(0, |last| u64::try_from(last).unwrap() + 1));
            for (index, page) in map.take_changed() {
                prop_assert_eq!(map.pages.get(&index), Some(&page));
            }
        }
    }
}
