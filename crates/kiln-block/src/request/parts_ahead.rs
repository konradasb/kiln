//! The announcement of the later parts of a read.
//!
//! The data of a read can alternate between an overlay and the files below it. The parts are read
//! one after another, so without an announcement, each of them waits for the storage. The kernel
//! instead learns of all later parts as soon as one part has waited, and reads them into the page
//! cache at the same time. If the data is in the page cache already, an announcement would only
//! cost time.

use std::ops::Range;

use kiln_overlay::Overlay;
use kiln_units::ByteSize;

use super::{Action, DataRange, Request};
use crate::disk::SECTOR_SIZE;
use crate::disk_file::DiskFile;

/// The maximum number of bytes of a request that one announcement covers.
const ANNOUNCED_AT_ONCE: ByteSize = ByteSize::from_mib(1);

impl Request {
    /// Records that a part has waited for the storage, so that later parts probably wait too.
    pub(crate) fn note_wait(&mut self) {
        self.announced = self.announced.or(Some(self.done));
    }

    /// Returns whether the parts after the located one should be announced.
    pub(crate) fn has_parts_ahead(&self) -> bool {
        let (Action::Read(range), Some(announced)) = (self.action, self.announced) else {
            return false;
        };
        let end = self.done.checked_add(self.part.size).unwrap_or(range.size);
        end < range.size && end > announced
    }

    /// Returns the ranges of the files with the parts after the located one, and records their
    /// announcement.
    pub(crate) fn parts_ahead(&mut self, overlay: &Overlay) -> Vec<(DiskFile, Range<u64>)> {
        let Action::Read(range) = self.action else {
            return Vec::new();
        };
        let start = self.done.checked_add(self.part.size).unwrap_or(range.size);
        let end = start.checked_add(ANNOUNCED_AT_ONCE).unwrap_or(range.size);
        let end = end.min(range.size);
        self.announced = Some(end);
        let ahead = DataRange {
            position: range.position.saturating_add(start.as_u64()),
            size: end.checked_sub(start).unwrap_or(ByteSize::ZERO),
        };
        ranges_of(overlay, ahead.sectors())
    }
}

/// Returns the range of each file with data of these sectors. It extends from the first to the last
/// part in the file, and can include outdated data of sectors that another file contains.
pub(crate) fn ranges_of(overlay: &Overlay, mut sectors: Range<u64>) -> Vec<(DiskFile, Range<u64>)> {
    let mut ranges: Vec<(DiskFile, Range<u64>)> = Vec::new();
    while !sectors.is_empty() {
        let run = overlay.run(sectors.clone());
        let count = run.end.saturating_sub(sectors.start);
        let part = DataRange {
            position: sectors.start.saturating_mul(SECTOR_SIZE),
            size: ByteSize::from_bytes(count.saturating_mul(SECTOR_SIZE)),
        };
        sectors.start = run.end;
        let Some(part) = part.in_place(overlay, run.place) else {
            continue;
        };
        let end = part.position.saturating_add(part.size.as_u64());
        match ranges.iter_mut().find(|(file, _)| *file == part.file) {
            Some((_, positions)) => positions.end = end,
            None => ranges.push((part.file, part.position..end)),
        }
    }
    ranges
}
