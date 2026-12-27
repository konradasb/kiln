//! The progress of a snapshot, for clients.

use std::mem;
use std::time::{Duration, Instant};

use kiln_snapshot::SnapshotId;
use kiln_units::ByteSize;

/// The minimum interval between reports. A shorter snapshot has no reports.
const INTERVAL: Duration = Duration::from_millis(100);

/// The number of parts of a snapshot. There is at most one report for each part, so that the
/// reports do not displace other events of the VM for a client that connects later.
const PART_COUNT: u64 = 10;

/// The progress of a snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SnapshotProgress {
    /// The ID of the snapshot.
    pub id: SnapshotId,
    /// The processed size. When it equals `size`, a part of the data may still have to be
    /// synchronized.
    pub written: ByteSize,
    /// The total size of the memory and the disks. The files can be smaller, because ranges of
    /// zeros are holes.
    pub size: ByteSize,
}

/// The state of the progress reports.
#[derive(Debug)]
pub(super) struct ProgressCount {
    /// The current progress.
    progress: SnapshotProgress,
    /// The number of complete parts at the last report.
    reported_parts: u64,
    /// The time of the last report.
    reported: Instant,
    /// The size of the current piece.
    piece: u64,
}

impl ProgressCount {
    /// Starts at this time, with this processed size.
    pub(super) fn new(id: SnapshotId, written: u64, size: u64, now: Instant) -> Self {
        let parts = written.saturating_mul(PART_COUNT).checked_div(size);
        Self {
            progress: SnapshotProgress {
                id,
                written: ByteSize::from_bytes(written),
                size: ByteSize::from_bytes(size),
            },
            reported_parts: parts.unwrap_or_default(),
            reported: now,
            piece: 0,
        }
    }

    /// Records the end of the previous piece and the start of one with this size. Returns the
    /// progress if a report is due.
    pub(super) fn begin_piece(&mut self, size: u64, now: Instant) -> Option<SnapshotProgress> {
        let written = mem::replace(&mut self.piece, size);
        self.add(written, now)
    }

    /// Adds to the processed size. Returns the progress if a report is due.
    fn add(&mut self, bytes: u64, now: Instant) -> Option<SnapshotProgress> {
        let SnapshotProgress { written, size, .. } = &mut self.progress;
        *written = ByteSize::from_bytes(written.as_u64().saturating_add(bytes)).min(*size);
        let parts = written.as_u64().saturating_mul(PART_COUNT);
        let parts = parts.checked_div(size.as_u64())?;
        let is_time = now.saturating_duration_since(self.reported) >= INTERVAL;
        if parts == self.reported_parts || !is_time {
            return None;
        }
        (self.reported_parts, self.reported) = (parts, now);
        Some(self.progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simulates a snapshot of 100 pieces, each of which takes this long. Returns the reported
    /// percentages.
    fn written_percents(piece_time: Duration) -> Vec<u64> {
        let mut now = Instant::now();
        let mut count = ProgressCount::new(SnapshotId::from_random([7; 16]), 0, 100, now);
        let mut reported = Vec::new();
        for _ in 0..100 {
            now += piece_time;
            reported.extend(count.add(1, now));
        }
        assert!(
            reported
                .iter()
                .all(|reported| reported.size.as_u64() == 100)
        );
        reported
            .iter()
            .map(|reported| reported.written.as_u64())
            .collect()
    }

    #[test]
    fn there_are_at_most_ten_reports() {
        let tenths: Vec<_> = (1..=10).map(|tenth| tenth * 10).collect();
        for piece_ms in [10, 50, 2000] {
            assert_eq!(written_percents(Duration::from_millis(piece_ms)), tenths);
        }
    }

    #[test]
    fn a_short_snapshot_has_fewer_or_no_reports() {
        assert_eq!(written_percents(Duration::from_millis(3)), [34, 68]);
        assert_eq!(written_percents(Duration::from_micros(900)), [0; 0]);
    }

    #[test]
    fn the_progress_of_a_live_copy_continues() {
        let start = Instant::now();
        let mut count = ProgressCount::new(SnapshotId::from_random([7; 16]), 80, 100, start);
        assert_eq!(count.begin_piece(5, start + INTERVAL), None);
        assert_eq!(count.begin_piece(15, start + INTERVAL), None);
        let reported = count.begin_piece(0, start + INTERVAL).unwrap();
        assert_eq!(
            (reported.written.as_u64(), reported.size.as_u64()),
            (100, 100)
        );
    }

    #[test]
    fn an_empty_snapshot_has_no_reports() {
        let start = Instant::now();
        let mut count = ProgressCount::new(SnapshotId::from_random([7; 16]), 0, 0, start);
        assert_eq!(count.add(0, start + INTERVAL), None);
    }
}
