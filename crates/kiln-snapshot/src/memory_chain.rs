//! The lookup of pages in a chain of incremental snapshots.

use std::fs::File;
use std::ops::Range;

use crate::PageSet;
use crate::page_set::Run;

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
            let pages = positions.start / PAGE_SIZE..positions.end.div_ceil(PAGE_SIZE);
            increment.pages.next_present(pages).is_some()
        })
    }

    /// Divides a range of positions into parts, each with the file that contains it. The parts are
    /// ascending, contiguous and as long as possible.
    pub fn parts(&self, positions: Range<u64>) -> impl Iterator<Item = (&File, Range<u64>)> {
        let Range { mut start, end } = positions;
        // The run of each increment at `start`. A search for each part would read the same long run
        // again and again.
        let mut runs = vec![Run::default(); self.increments.len()];
        std::iter::from_fn(move || {
            if start >= end {
                return None;
            }
            let page = start / PAGE_SIZE;
            let mut newest = &self.full;
            let mut next = end;
            for (Increment { file, pages }, run) in self.increments.iter().zip(&mut runs) {
                if run.end <= page {
                    *run = pages.run(page..end.div_ceil(PAGE_SIZE));
                }
                next = next.min(run.end.saturating_mul(PAGE_SIZE));
                if run.is_present {
                    newest = file;
                    break;
                }
            }
            let part = start..next;
            start = next;
            Some((newest, part))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::{AsRawFd, RawFd};
    use std::time::{Duration, Instant};

    use proptest::prelude::*;

    use super::*;

    /// The number of pages of the guest.
    const PAGES: u64 = 130;

    fn file() -> File {
        File::open("/dev/null").unwrap()
    }

    #[test]
    fn the_unchanged_pages_of_a_large_guest_are_searched_once() {
        // The newest snapshot of a guest with 64 GiB contains one page, and an older one contains
        // separate pages. A search up to the end of the memory for each part or piece would take
        // more than 10 s.
        let page_count = 1 << 24;
        let mut newest = PageSet::new(page_count);
        newest.insert(page_count - 1);
        let mut older = PageSet::new(page_count);
        for index in 0..1 << 14 {
            older.insert(2 * index);
        }
        let chain = MemoryChain::new([(file(), newest), (file(), older)], file());
        let start = Instant::now();
        let parts = chain.parts(0..page_count * PAGE_SIZE);
        assert_eq!(parts.count(), 2 * (1 << 14) + 1);
        let pieces = (0..page_count).step_by(512).map(|page| page..page + 512);
        let pieces = pieces.map(|pages| pages.start * PAGE_SIZE..pages.end * PAGE_SIZE);
        let changed = pieces.filter(|piece| chain.has_changes(piece));
        assert_eq!(changed.count(), 65);
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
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
