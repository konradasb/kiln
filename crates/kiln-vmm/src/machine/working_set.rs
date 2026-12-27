//! The working set of a restored guest.
//!
//! If the snapshot contains a working set, the loader maps its pages while the guest is running,
//! and tries to stay ahead of the guest. An earlier start would delay the creation of the machine,
//! because both change the address space of the process. Nothing waits for this work: the guest
//! loads a late page itself.
//!
//! If the snapshot contains no working set, the page accesses of the guest are tracked, so that a
//! client can record one.

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

use kiln_memory::{GuestMemory, PageUse, RamRange};
use kiln_snapshot::{PAGE_SIZE, SnapshotId, WorkingSet};
use kiln_units::ByteSize;

use crate::snapshot::RecordError;

/// The number of pages to read at once. The loader checks for other requests between these pieces.
const PIECE_PAGES: u64 = 512;

/// The knowledge about the working set of a guest.
#[derive(Debug)]
pub(crate) enum EarlyUse {
    /// Unknown, for this reason.
    Unknown(&'static str),
    /// Recorded in the snapshot.
    Recorded(WorkingSet),
    /// Tracked since the restore.
    Counted(SnapshotId, PageUse),
}

impl EarlyUse {
    /// Returns the pages to read ahead of the guest, if the working set is known.
    pub(super) fn read_ahead(&self, memory: &GuestMemory) -> Option<ReadAhead> {
        match self {
            Self::Recorded(working_set) => Some(ReadAhead::new(memory, working_set)),
            Self::Unknown(_) | Self::Counted(..) => None,
        }
    }

    /// Returns the working set of the guest since its restore from this snapshot.
    pub(crate) fn record(&self, snapshot: SnapshotId) -> Result<WorkingSet, RecordError> {
        let (origin, page_use) = match self {
            Self::Unknown(reason) => return Err(RecordError::NotKnown { reason }),
            Self::Recorded(_) => {
                let reason = "the snapshot had a working set already when the VM was restored";
                return Err(RecordError::NotKnown { reason });
            }
            Self::Counted(origin, page_use) => (*origin, page_use),
        };
        if origin != snapshot {
            return Err(RecordError::OtherSnapshot { origin, snapshot });
        }
        let used = page_use.pages()?;
        Ok(WorkingSet {
            snapshot,
            read: used.read,
            written: used.written,
        })
    }
}

/// The pages to read ahead of the guest.
#[derive(Debug)]
pub(super) struct ReadAhead {
    /// The pieces to read. Pages that the guest will write are first, because their page faults are
    /// the slowest.
    pieces: Vec<RamRange>,
    /// The number of pieces that the guest will write.
    written_count: usize,
    /// Whether the remaining pieces should be skipped.
    is_abandoned: AtomicBool,
}

impl ReadAhead {
    /// Returns the pages of a working set in this memory.
    fn new(memory: &GuestMemory, working_set: &WorkingSet) -> Self {
        let regions: Vec<_> = memory.regions().map(|(range, _)| range).collect();
        // The recorded working set may contain hotplug memory that this guest does not have.
        let usable = |pages: &[Range<u64>]| {
            let mut pieces = split(&regions, pages);
            pieces.retain(|piece| memory.host_range(piece.start, piece.size).is_ok());
            pieces
        };
        let mut pieces = usable(&working_set.written);
        let written_count = pieces.len();
        pieces.extend(usable(&working_set.read));
        Self {
            pieces,
            written_count,
            is_abandoned: AtomicBool::new(false),
        }
    }

    /// Reads the pieces, until all are read or the work is abandoned. Returns the number of pieces
    /// that were read.
    pub(super) fn read(&self, memory: &GuestMemory) -> usize {
        let mut ready_count = 0;
        for (index, piece) in self.pieces.iter().enumerate() {
            if self.is_abandoned.load(Ordering::Relaxed) {
                break;
            }
            let result = if index < self.written_count {
                memory.touch(*piece)
            } else {
                memory.map_to_read(*piece)
            };
            if let Err(error) = result {
                // The guest detects a relevant error itself.
                log::debug!("cannot read guest memory ahead: {error}");
                break;
            }
            ready_count += 1;
        }
        ready_count
    }

    /// Skips the remaining pieces.
    pub(super) fn abandon(&self) {
        self.is_abandoned.store(true, Ordering::Relaxed);
    }
}

/// Converts page ranges to address ranges in the regions of the guest memory, split into pieces.
/// Pages beyond the end are ignored.
fn split(regions: &[RamRange], pages: &[Range<u64>]) -> Vec<RamRange> {
    let mut pieces = Vec::new();
    let mut first_page = 0_u64;
    for region in regions {
        let end_page = first_page + region.size.as_u64() / PAGE_SIZE;
        // Both lists are sorted, so the ranges in this region are adjacent.
        let start = pages.partition_point(|range| range.end <= first_page);
        let here = pages.iter().skip(start);
        for range in here.take_while(|range| range.start < end_page) {
            let mut page = range.start.max(first_page);
            let end = range.end.min(end_page);
            while page < end {
                let count = (end - page).min(PIECE_PAGES);
                let offset = ByteSize::from_bytes((page - first_page) * PAGE_SIZE);
                pieces.extend(region.start.checked_add(offset).map(|start| RamRange {
                    start,
                    size: ByteSize::from_bytes(count * PAGE_SIZE),
                }));
                page += count;
            }
        }
        first_page = end_page;
    }
    pieces
}

#[cfg(test)]
mod tests {
    use kiln_units::GuestAddress;

    use super::*;

    /// Returns a range with this number of pages.
    fn ram(start: u64, pages: u64) -> RamRange {
        RamRange {
            start: GuestAddress::new(start),
            size: ByteSize::from_bytes(pages * PAGE_SIZE),
        }
    }

    #[test]
    fn ranges_across_a_gap_in_the_memory_are_split() {
        let high = 1 << 32;
        let regions = [ram(0, 1000), ram(high, 1000)];
        let found = split(&regions, &[3..4, 998..1002, 1999..2005, 3000..3001]);
        let page = |start: u64, page: u64| start + page * PAGE_SIZE;
        assert_eq!(
            found,
            [
                ram(page(0, 3), 1),
                ram(page(0, 998), 2),
                ram(high, 2),
                ram(page(high, 999), 1)
            ]
        );
        let found = split(&regions, std::slice::from_ref(&(100..700)));
        assert_eq!(found, [ram(page(0, 100), 512), ram(page(0, 612), 88)]);
    }

    #[test]
    fn nothing_is_read_after_the_work_is_abandoned() {
        let memory = GuestMemory::new(&[ram(0, 1024)], kiln_memory::Backing::Private).unwrap();
        let working_set = WorkingSet {
            snapshot: "00".repeat(16).parse().unwrap(),
            read: std::iter::once(600..601).collect(),
            written: std::iter::once(0..513).collect(),
        };
        let read_ahead = ReadAhead::new(&memory, &working_set);
        assert_eq!((read_ahead.pieces.len(), read_ahead.written_count), (3, 2));
        read_ahead.abandon();
        assert_eq!(read_ahead.read(&memory), 0);
    }
}
