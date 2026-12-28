//! The lookup of pages in a chain of incremental snapshots.

use std::fs::File;
use std::ops::Range;

use crate::PageSet;

/// The page size, which is the granularity of an incremental snapshot.
pub const PAGE_SIZE: u64 = 4096;

/// The memory files of a snapshot. A full snapshot has a single file. An incremental snapshot also
/// needs the files of its parents, up to a full snapshot.
#[derive(Debug)]
pub struct MemoryChain {
    /// The incremental snapshots, from the newest to the oldest.
    increments: Vec<Increment>,
    /// The memory file of the full snapshot, which contains all pages.
    full: File,
}

/// The memory of an incremental snapshot.
#[derive(Debug)]
struct Increment {
    /// The memory file.
    file: File,
    /// The pages in the file.
    pages: PageSet,
}

impl MemoryChain {
    /// Creates a chain from the files and page sets of the incremental snapshots, from the newest
    /// to the oldest, and the file of the full snapshot.
    #[must_use]
    pub fn new(increments: impl IntoIterator<Item = (File, PageSet)>, full: File) -> Self {
        let increments = increments.into_iter();
        Self {
            increments: increments
                .map(|(file, pages)| Increment { file, pages })
                .collect(),
            full,
        }
    }

    /// Returns the file of the full snapshot. Its holes are pages of zeros, unless a newer snapshot
    /// contains these pages.
    #[must_use]
    pub fn full(&self) -> &File {
        &self.full
    }

    /// Returns all files, from the newest snapshot to the oldest.
    pub fn files(&self) -> impl Iterator<Item = &File> {
        let increments = self.increments.iter().map(|increment| &increment.file);
        increments.chain([&self.full])
    }

    /// Returns whether any incremental snapshot contains a page in this range of positions.
    #[must_use]
    pub fn has_changes(&self, positions: &Range<u64>) -> bool {
        self.increments.iter().any(|increment| {
            let next = increment.pages.next_present(positions.start / PAGE_SIZE);
            next.is_some_and(|page| page.saturating_mul(PAGE_SIZE) < positions.end)
        })
    }

    /// Divides a range of positions into parts, each with the file that contains it. The parts are
    /// ascending, contiguous and as long as possible.
    pub fn parts(&self, positions: Range<u64>) -> impl Iterator<Item = (&File, Range<u64>)> {
        let Range { mut start, end } = positions;
        std::iter::from_fn(move || {
            if start >= end {
                return None;
            }
            let (file, last) = self.newest(start / PAGE_SIZE);
            let next = last.map_or(end, |page| page.saturating_mul(PAGE_SIZE).min(end));
            let part = start..next;
            start = next;
            Some((file, part))
        })
    }

    /// Returns the file with the newest version of a page, and the first later page that may be in
    /// another file.
    fn newest(&self, page: u64) -> (&File, Option<u64>) {
        // The next page that a newer snapshot contains.
        let mut limit: Option<u64> = None;
        let nearest = |one: Option<u64>, other: Option<u64>| one.into_iter().chain(other).min();
        for Increment { file, pages } in &self.increments {
            if pages.contains(page) {
                return (file, nearest(limit, pages.next_absent(page)));
            }
            limit = nearest(limit, pages.next_present(page));
        }
        (&self.full, limit)
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::{AsRawFd, RawFd};

    use proptest::prelude::*;

    use super::*;

    /// The number of pages of the guest.
    const PAGES: u64 = 130;

    fn file() -> File {
        File::open("/dev/null").unwrap()
    }

    proptest! {
        #[test]
        fn each_page_comes_from_the_newest_snapshot_that_contains_it(
            // The changed pages of each snapshot.
            increments in prop::collection::vec(
                prop::collection::btree_set(0..PAGES, 0..60), 0..4),
            start in 0..PAGES,
            count in 0..PAGES,
        ) {
            let full = file();
            let mut expected = vec![full.as_raw_fd(); usize::try_from(PAGES).unwrap()];
            let mut files = Vec::new();
            for pages in &increments {
                let mut set = PageSet::new(PAGES);
                let file = file();
                for page in pages {
                    set.insert(*page);
                    expected[usize::try_from(*page).unwrap()] = file.as_raw_fd();
                }
                files.push((file, set));
            }
            let chain = MemoryChain::new(files.into_iter().rev(), full);
            let end = (start + count).min(PAGES);
            let positions = start * PAGE_SIZE..end * PAGE_SIZE;
            let mut found: Vec<RawFd> = Vec::new();
            let mut last = None;
            for (file, part) in chain.parts(positions.clone()) {
                let next = start + u64::try_from(found.len()).unwrap();
                prop_assert_eq!(part.start, next * PAGE_SIZE);
                prop_assert_ne!(last, Some(file.as_raw_fd()));
                last = Some(file.as_raw_fd());
                let pages = part.start / PAGE_SIZE..part.end / PAGE_SIZE;
                found.extend(pages.map(|_| file.as_raw_fd()));
            }
            let pages = usize::try_from(start).unwrap()..usize::try_from(end).unwrap();
            prop_assert_eq!(&found[..], &expected[pages]);
            let is_changed = increments.iter().flatten().any(|page| (start..end).contains(page));
            prop_assert_eq!(chain.has_changes(&positions), is_changed);
        }
    }
}
