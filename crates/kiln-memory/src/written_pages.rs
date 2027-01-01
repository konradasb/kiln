//! Record of the pages that Kiln has written.
//!
//! The dirty log of KVM contains the pages that the guest has written, but not those that Kiln has
//! written for its devices. An incremental snapshot or a migration needs both.

use std::sync::atomic::Ordering;

use kiln_units::ByteSize;

use crate::synchronization::AtomicU64;

/// The page size of the record, which is that of KVM's dirty log.
pub(crate) const PAGE: ByteSize = ByteSize::from_kib(4);

/// [`PAGE`] in bytes, as an integer.
pub(crate) const BYTES_IN_PAGE: u64 = PAGE.as_u64();

/// The number of pages for each word of the bitmap.
pub(crate) const PAGES_IN_WORD: u64 = 64;

/// A bitmap of the pages in a region.
#[derive(Debug)]
pub(crate) struct WrittenPages {
    /// The words. The lowest bit of the first word is the first page.
    words: Vec<AtomicU64>,
}

impl WrittenPages {
    /// Returns a bitmap for `size` of RAM without written pages.
    pub(crate) fn new(size: ByteSize) -> Self {
        let words = size
            .as_u64()
            .div_ceil(PAGE.as_u64())
            .div_ceil(PAGES_IN_WORD);
        Self {
            words: (0..words).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    /// Marks every page that contains one of the `size` bytes at `offset`. It must be called after
    /// the write, so that the reader of the mark finds the new content.
    pub(crate) fn mark(&self, offset: usize, size: ByteSize) {
        let Some(last) = size.checked_sub(ByteSize::from_bytes(1)) else {
            return;
        };
        let start = ByteSize::from_usize(offset);
        let end = start.as_u64().saturating_add(last.as_u64());
        for page in start.as_u64() / BYTES_IN_PAGE..=end / BYTES_IN_PAGE {
            let word = ByteSize::from_bytes(page / PAGES_IN_WORD).as_usize();
            if let Some(word) = self.words.get(word) {
                word.fetch_or(1 << (page % PAGES_IN_WORD), Ordering::Release);
            }
        }
    }

    /// Returns the bitmap, and replaces it by an empty one.
    pub(crate) fn take(&self) -> Vec<u64> {
        self.words
            .iter()
            .map(|word| word.swap(0, Ordering::Acquire))
            .collect()
    }
}

#[cfg(test)]
#[cfg(not(loom))]
mod tests {
    use super::*;

    #[test]
    fn every_written_page_is_marked_once() {
        let pages = WrittenPages::new(ByteSize::from_kib(4 * 130));
        pages.mark(0xfff, ByteSize::from_bytes(2));
        pages.mark(64 * 0x1000, ByteSize::from_bytes(1));
        pages.mark(129 * 0x1000, ByteSize::from_kib(4));
        pages.mark(0x5000, ByteSize::ZERO);
        assert_eq!(pages.take(), [0b11, 0b1, 0b10]);
        assert_eq!(pages.take(), [0, 0, 0]);
    }
}
