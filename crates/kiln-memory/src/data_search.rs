//! The search for data in the sparse files of a snapshot and its parents.
//!
//! The newest version of the guest memory alternates between these files, so a reader visits each
//! file in thousands of small parts. On tmpfs, a search for the next hole examines every page
//! before it. Without a memory of earlier searches, each part would therefore examine the same long
//! run of data again.

use std::fs::File;
use std::io;
use std::ops::Range;
use std::ptr;

use rustix::fs::{SeekFrom, seek};
use rustix::io::Errno;

/// A search for data in several files, which remembers the last result for each file. No part of a
/// file is examined twice if the positions in that file are ascending.
///
/// The files must not change during the search.
#[derive(Debug, Default)]
pub struct DataSearch<'files> {
    /// The last result for each file.
    found: Vec<(&'files File, Stretch)>,
}

impl<'files> DataSearch<'files> {
    /// Returns the first range of these positions that is not a hole of the file. A range can end
    /// before the next hole only at the end of the positions.
    ///
    /// Positions beyond the end of the file count as a hole. The caller must therefore check the
    /// size of the file after the search, because the file may have been truncated.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be examined, or if its file system cannot search for data.
    pub fn next_data(
        &mut self,
        file: &'files File,
        positions: Range<u64>,
    ) -> io::Result<Option<Range<u64>>> {
        let seek = |target| seek(file, target);
        // A chain of snapshots has few files.
        let mut found = self.found.iter_mut();
        if let Some((_, stretch)) = found.find(|(known, _)| ptr::eq(*known, file)) {
            return Ok(stretch.next_data(positions, seek)?);
        }
        let mut stretch = Stretch::default();
        let data = stretch.next_data(positions, seek)?;
        self.found.push((file, stretch));
        Ok(data)
    }
}

/// The known part of a file: a hole, which can be empty, and the data after it.
#[derive(Debug, Default)]
struct Stretch {
    /// The start of the hole.
    start: u64,
    /// The data. It is empty until its end is known.
    data: Range<u64>,
}

impl Stretch {
    /// Returns the first range of these positions that contains data. `seek` searches the file.
    fn next_data(
        &mut self,
        positions: Range<u64>,
        mut seek: impl FnMut(SeekFrom) -> Result<u64, Errno>,
    ) -> Result<Option<Range<u64>>, Errno> {
        if positions.is_empty() {
            return Ok(None);
        }
        if !(self.start..self.data.end).contains(&positions.start) {
            let data = match seek(SeekFrom::Data(positions.start)) {
                // The rest of the file is a hole.
                Err(Errno::NXIO) => u64::MAX,
                found => found?,
            };
            *self = Self {
                start: positions.start,
                data: data..data,
            };
        }
        if self.data.start >= positions.end {
            return Ok(None);
        }
        if self.data.is_empty() {
            self.data.end = seek(SeekFrom::Hole(self.data.start))?;
        }
        let start = self.data.start.max(positions.start);
        Ok(Some(start..self.data.end.min(positions.end)))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::os::unix::fs::FileExt;

    use kiln_test_files::unlinked_file;
    use proptest::prelude::*;

    use super::*;

    /// The number of blocks of a file.
    const BLOCKS: u64 = 40;

    /// Returns the result of a system call for a file whose blocks are holes or data. The size of a
    /// block is one byte.
    fn seek_in(is_data: &[bool], target: SeekFrom) -> Result<u64, Errno> {
        let (from, wanted) = match target {
            SeekFrom::Data(from) => (from, true),
            SeekFrom::Hole(from) => (from, false),
            _ => unreachable!("the search uses no other target"),
        };
        let size = u64::try_from(is_data.len()).unwrap();
        if from >= size {
            return Err(Errno::NXIO);
        }
        let is_wanted = |position: &u64| is_data[usize::try_from(*position).unwrap()] == wanted;
        // The end of a file counts as a hole.
        let end = (!wanted).then_some(size);
        (from..size).find(is_wanted).or(end).ok_or(Errno::NXIO)
    }

    #[test]
    fn a_long_run_is_searched_once() {
        let mut is_data = [true; 1000];
        is_data[600..].fill(false);
        let searches = Cell::new(0);
        let mut stretch = Stretch::default();
        for start in (0..1000).step_by(2) {
            let data = stretch.next_data(start..start + 1, |target| {
                searches.set(searches.get() + 1);
                seek_in(&is_data, target)
            });
            assert_eq!(data, Ok((start < 600).then_some(start..start + 1)));
        }
        // The searches find the start and the end of the data, and the absence of more data.
        assert_eq!(searches.get(), 3);
    }

    proptest! {
        #[test]
        fn the_result_does_not_depend_on_earlier_searches(
            is_data in prop::collection::vec(any::<bool>(), 0..40),
            // The positions are not ascending, and can be beyond the end of the file.
            parts in prop::collection::vec((0..BLOCKS + 5, 0..BLOCKS), 1..20),
        ) {
            let mut stretch = Stretch::default();
            for (start, count) in parts {
                let positions = start..start + count;
                let has_data = |position: &u64| {
                    is_data.get(usize::try_from(*position).unwrap()).copied().unwrap_or(false)
                };
                let first = positions.clone().find(has_data);
                let expected = first.map(|first| {
                    let after = (first..positions.end).find(|position| !has_data(position));
                    first..after.unwrap_or(positions.end)
                });
                let found = stretch.next_data(positions, |target| seek_in(&is_data, target));
                prop_assert_eq!(found, Ok(expected));
            }
        }
    }

    #[test]
    fn the_results_of_two_files_are_separate() {
        const SIZE: u64 = 1 << 20;
        let files = [0, SIZE].map(|start| {
            let file = unlinked_file(&[]);
            file.set_len(3 * SIZE).unwrap();
            let content = vec![1; usize::try_from(SIZE).unwrap()];
            file.write_all_at(&content, start).unwrap();
            file
        });
        let mut search = DataSearch::default();
        for start in [0, SIZE / 2, SIZE, 3 * SIZE / 2, 2 * SIZE] {
            let positions = start..start + SIZE / 2;
            for (file, data) in files.iter().zip([0..SIZE, SIZE..2 * SIZE]) {
                let expected = data.contains(&start).then_some(positions.clone());
                let found = search.next_data(file, positions.clone()).unwrap();
                assert_eq!(found, expected);
            }
        }
    }
}
