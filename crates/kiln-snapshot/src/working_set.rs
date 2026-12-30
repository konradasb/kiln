//! The working set file, which lists the memory that a guest uses directly after a restore.
//!
//! Kiln records the working set of one restored VM, and prefetches this memory in later restores.
//! The file is only a hint: a missing or incorrect file makes a restore slower, but never
//! incorrect. The file therefore has no checksum, and Kiln ignores an invalid file.

use std::io::{self, Read, Write};
use std::ops::Range;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{PAGE_SIZE, SnapshotId};

/// The format version.
const FORMAT: u32 = 1;

/// The pages that a guest used after a restore. Page 0 is the first page in the file `memory`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkingSet {
    /// The ID of the snapshot.
    pub snapshot: SnapshotId,
    /// The pages that the guest only read, in ascending order.
    pub read: Vec<Range<u64>>,
    /// The pages that the guest wrote, in ascending order.
    pub written: Vec<Range<u64>>,
}

/// Reasons why a working set cannot be used.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum WorkingSetError {
    /// The file cannot be read or written.
    #[error(transparent)]
    File(#[from] io::Error),
    /// The file has another type, or is incomplete.
    #[error("the file is not a working set: {0}")]
    NotAWorkingSet(String),
    /// The working set belongs to another snapshot, or has an unsupported format.
    #[error("the working set is not usable: {0}")]
    Unsuitable(&'static str),
}

/// The content of the file.
#[derive(Debug, Deserialize, Serialize)]
struct Document {
    /// The format version. The name of the field identifies the file type.
    #[serde(rename = "kiln_working_set")]
    format: u32,
    /// The ID of the snapshot.
    snapshot: SnapshotId,
    /// The page size.
    page_bytes: u64,
    /// The ranges of pages that were only read, as first page and number of pages.
    read: Vec<(u64, u64)>,
    /// The ranges of written pages, in the same form.
    written: Vec<(u64, u64)>,
}

impl WorkingSet {
    /// The maximum file size. [`Self::read`] refuses a larger file. A guest that used every second
    /// page of 8 GiB needs about this size.
    pub const MAX_BYTES: u64 = 16 << 20;

    /// Writes the working set to an empty file.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be written.
    pub fn write(&self, file: &mut impl Write) -> Result<(), WorkingSetError> {
        let counted = |ranges: &[Range<u64>]| {
            let ranges = ranges.iter();
            ranges
                .map(|range| (range.start, range.end.saturating_sub(range.start)))
                .collect()
        };
        let document = Document {
            format: FORMAT,
            snapshot: self.snapshot,
            page_bytes: PAGE_SIZE,
            read: counted(&self.read),
            written: counted(&self.written),
        };
        let mut bytes = serde_json::to_vec(&document).map_err(not_a_working_set)?;
        bytes.push(b'\n');
        Ok(file.write_all(&bytes)?)
    }

    /// Reads the working set of a snapshot whose guest has this many pages. All returned pages are
    /// within guest memory.
    ///
    /// # Errors
    ///
    /// Fails if the file is invalid, or belongs to another snapshot.
    pub fn read(
        file: impl Read,
        snapshot: SnapshotId,
        page_count: u64,
    ) -> Result<Self, WorkingSetError> {
        let mut bytes = Vec::new();
        file.take(Self::MAX_BYTES).read_to_end(&mut bytes)?;
        let document: Document = serde_json::from_slice(&bytes).map_err(not_a_working_set)?;
        if document.format != FORMAT || document.page_bytes != PAGE_SIZE {
            return Err(WorkingSetError::Unsuitable("its format is not supported"));
        }
        if document.snapshot != snapshot {
            return Err(WorkingSetError::Unsuitable(
                "it belongs to another snapshot",
            ));
        }
        let ranges = |counted| {
            ranges(counted, page_count).ok_or(WorkingSetError::Unsuitable(
                "its pages are not in ascending order, or beyond the end of guest memory",
            ))
        };
        Ok(Self {
            snapshot,
            read: ranges(document.read)?,
            written: ranges(document.written)?,
        })
    }

    /// Returns the number of pages that were only read, and the number of written pages.
    #[must_use]
    pub fn page_counts(&self) -> [u64; 2] {
        [&self.read, &self.written].map(|ranges| {
            let counts = ranges.iter();
            let counts = counts.map(|range| range.end.saturating_sub(range.start));
            counts.fold(0, u64::saturating_add)
        })
    }
}

/// Converts pairs of first page and number of pages to ranges. Returns `None` if a range is empty,
/// not in ascending order, or beyond the last page.
fn ranges(counted: Vec<(u64, u64)>, page_count: u64) -> Option<Vec<Range<u64>>> {
    let mut end_before = 0;
    let ranges = counted.into_iter().map(|(start, count)| {
        let end = start.checked_add(count)?;
        let is_next = start >= end_before && start < end && end <= page_count;
        end_before = end;
        is_next.then_some(start..end)
    });
    ranges.collect()
}

/// Converts a JSON error.
#[expect(
    clippy::needless_pass_by_value,
    reason = "this is what `map_err` passes"
)]
fn not_a_working_set(error: serde_json::Error) -> WorkingSetError {
    WorkingSetError::NotAWorkingSet(error.to_string())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// The snapshot in the tests.
    const SNAPSHOT: &str = "000102030405060708090a0b0c0d0e0f";

    fn read(text: &str) -> Result<WorkingSet, WorkingSetError> {
        WorkingSet::read(text.as_bytes(), SNAPSHOT.parse().unwrap(), 100)
    }

    /// Returns a file with these ranges of read pages.
    fn file(read: &str) -> String {
        let header = format!(r#""kiln_working_set":1,"snapshot":"{SNAPSHOT}","page_bytes":4096"#);
        format!(r#"{{{header},"read":{read},"written":[[7,1]]}}"#)
    }

    #[test]
    fn a_written_working_set_can_be_read() {
        let set = WorkingSet {
            snapshot: SNAPSHOT.parse().unwrap(),
            read: vec![0..3, 5..6, 99..100],
            written: std::iter::once(7..8).collect(),
        };
        assert_eq!(set.page_counts(), [5, 1]);
        let mut bytes = Vec::new();
        set.write(&mut bytes).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(text, file("[[0,3],[5,1],[99,1]]") + "\n");
        assert_eq!(read(&text).unwrap(), set);
    }

    #[test]
    fn invalid_working_sets_are_rejected() {
        for ranges in [
            "[[5,1],[0,3]]",
            "[[0,3],[2,1]]",
            "[[0,0]]",
            "[[99,2]]",
            "[[1,-1]]",
        ] {
            assert!(read(&file(ranges)).is_err(), "{ranges}");
        }
        assert!(read(&file(&format!("[[1,{}]]", u64::MAX))).is_err());
        assert!(read(&file("[]").replace("f\"", "e\"")).is_err());
        assert!(read(&file("[]").replace("set\":1", "set\":2")).is_err());
        assert!(read(&file("[]")).is_ok());
        assert!(read("").is_err());
    }

    proptest! {
        #[test]
        fn arbitrary_files_are_handled(text in "\\PC*", ranges in "[\\[\\],0-9]{0,40}") {
            let _ = read(&text);
            if let Ok(set) = read(&file(&ranges)) {
                prop_assert!(set.read.iter().all(|range| range.end <= 100 && !range.is_empty()));
            }
        }
    }
}
