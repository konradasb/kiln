//! A set of pieces that several threads read and change.

use std::ops::Range;
use std::sync::atomic::Ordering;

use crate::synchronization::AtomicU64;

/// The number of pieces in a word.
const WORD_SIZE: u64 = 64;

/// A set of piece numbers, with one bit for each piece.
///
/// A thread that finds a number in the set also sees everything that happened before its insertion.
#[derive(Debug)]
pub(crate) struct PieceSet {
    /// The bits. Bit `n % 64` of word `n / 64` belongs to piece `n`.
    words: Vec<AtomicU64>,
}

impl PieceSet {
    /// Returns an empty set for this number of pieces.
    pub(crate) fn new(count: u64) -> Self {
        let words = (0..count.div_ceil(WORD_SIZE)).map(|_| AtomicU64::new(0));
        Self {
            words: words.collect(),
        }
    }

    /// Adds these numbers. The file must already contain the pieces.
    pub(crate) fn insert(&self, numbers: &Range<u64>) {
        for (word, mask) in self.masks(numbers) {
            word.fetch_or(mask, Ordering::Release);
        }
    }

    /// Removes these numbers.
    pub(crate) fn remove(&self, numbers: &Range<u64>) {
        for (word, mask) in self.masks(numbers) {
            word.fetch_and(!mask, Ordering::Release);
        }
    }

    /// Removes all numbers.
    pub(crate) fn clear(&self) {
        for word in &self.words {
            word.store(0, Ordering::Release);
        }
    }

    /// Returns whether the set contains all these numbers.
    pub(crate) fn contains(&self, numbers: &Range<u64>) -> bool {
        let mut masks = self.masks(numbers);
        masks.all(|(word, mask)| word.load(Ordering::Acquire) & mask == mask)
    }

    /// Returns the range from the first to the last of these numbers that the set lacks, or `None`
    /// if it contains all of them.
    pub(crate) fn missing_in(&self, numbers: &Range<u64>) -> Option<Range<u64>> {
        let is_missing = |number: &u64| !self.contains(&(*number..number.saturating_add(1)));
        let first = numbers.clone().find(is_missing)?;
        let last = numbers.clone().rev().find(is_missing).unwrap_or(first);
        Some(first..last.saturating_add(1))
    }

    /// Returns the words with these numbers, each with the mask of its numbers. Numbers beyond the
    /// end of the set are ignored.
    fn masks(&self, numbers: &Range<u64>) -> impl Iterator<Item = (&AtomicU64, u64)> {
        let numbers = numbers.clone();
        let indices = numbers.start / WORD_SIZE..numbers.end.div_ceil(WORD_SIZE);
        indices.filter_map(move |index| {
            let first = index.saturating_mul(WORD_SIZE);
            let start = numbers.start.saturating_sub(first);
            let end = numbers.end.saturating_sub(first).min(WORD_SIZE);
            let word = self.words.get(usize::try_from(index).ok()?)?;
            Some((word, bits_below(end) & !bits_below(start)))
        })
    }
}

/// Returns the word whose lowest `count` bits are set.
fn bits_below(count: u64) -> u64 {
    let shift = u32::try_from(count).unwrap_or(u32::MAX);
    u64::MAX.checked_shl(shift).map_or(u64::MAX, |above| !above)
}

impl Clone for PieceSet {
    fn clone(&self) -> Self {
        let words = self.words.iter();
        let words = words.map(|word| AtomicU64::new(word.load(Ordering::Acquire)));
        Self {
            words: words.collect(),
        }
    }
}

#[cfg(test)]
#[cfg(not(loom))]
mod tests {
    use std::collections::BTreeSet;

    use proptest::prelude::*;

    use super::*;

    proptest! {
        #[test]
        fn the_set_equals_a_set_of_numbers(
            changes in proptest::collection::vec((any::<bool>(), 0_u64..300, 0_u64..300), 1..20),
        ) {
            let set = PieceSet::new(300);
            let mut expected = BTreeSet::new();
            for (is_insert, one, other) in changes {
                let numbers = one.min(other)..one.max(other);
                if is_insert {
                    set.insert(&numbers);
                    expected.extend(numbers.clone());
                } else {
                    set.remove(&numbers);
                    expected.retain(|number| !numbers.contains(number));
                }
                prop_assert_eq!(
                    set.contains(&numbers),
                    numbers.clone().all(|number| expected.contains(&number))
                );
                let mut missing = numbers.clone().filter(|number| !expected.contains(number));
                let first = missing.next();
                let last = missing.next_back().or(first);
                let missing = first.zip(last).map(|(first, last)| first..last + 1);
                prop_assert_eq!(set.missing_in(&numbers), missing);
                let copy = set.clone();
                for number in 0..300 {
                    let is_expected = expected.contains(&number);
                    prop_assert_eq!(copy.contains(&(number..number + 1)), is_expected);
                }
            }
            set.clear();
            prop_assert!(!(0..300).any(|number| set.contains(&(number..number + 1))));
        }
    }

    #[test]
    fn numbers_beyond_the_end_are_ignored() {
        let set = PieceSet::new(64);
        set.insert(&(60..1000));
        assert!(set.contains(&(60..64)));
        assert!(set.contains(&(64..64)));
    }
}
