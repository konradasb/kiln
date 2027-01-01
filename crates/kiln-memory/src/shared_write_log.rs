//! Log of the pages that other processes write.
//!
//! A back end of a vhost-user device writes to the guest memory without KVM and without Kiln. It
//! records these writes in a file that it shares with Kiln, in the format of the vhost protocol:
//! one bit for each 4 KiB page of the guest address space, from address 0 on. The lowest bit of the
//! first byte is the first page. Kiln regards the content of the file as untrusted. A wrong bit
//! only causes an unnecessary copy of a page, or an old page in a snapshot.

use std::fs::File;
use std::sync::atomic::Ordering;

use kiln_units::{ByteSize, GuestAddress};

use crate::host::create_memory_file;
use crate::mapping::{Mapping, Pages, Source};
use crate::synchronization::{AtomicBool, AtomicU64};
use crate::written_pages::{PAGE, PAGES_IN_WORD};
use crate::{MemoryError, RamRange};

/// The part of the address space for each word of the log.
const COVERED_BY_WORD: ByteSize = ByteSize::from_bytes(PAGE.as_u64() * PAGES_IN_WORD);

/// [`COVERED_BY_WORD`] in bytes, as an integer.
const BYTES_IN_WORD: u64 = COVERED_BY_WORD.as_u64();

/// The size of a word of the log.
const WORD: ByteSize = ByteSize::from_bytes(8);

/// The size of the address space after the RAM that the log also covers. Images of pmem devices can
/// be added there. Some back ends exit if they write to a page that is not in the log. The log for
/// this size has 32 MiB, of which the host only allocates the pages in use.
const ROOM: ByteSize = ByteSize::from_gib(1 << 10);

/// A log for the writes of other processes to the guest memory.
#[derive(Debug)]
pub struct SharedWriteLog {
    /// The file with the log.
    file: File,
    /// The size of the file.
    size: ByteSize,
    /// The log.
    mapping: Mapping,
    /// Whether some writes since the last [`Self::take`] may be missing in the log.
    is_incomplete: AtomicBool,
}

/// The access to the entries of a log since a point in time.
#[derive(Debug)]
pub(crate) struct LoggedWrites<'log> {
    /// The log.
    log: &'log SharedWriteLog,
    /// Whether the log lacks writes, so that all pages count as written.
    is_incomplete: bool,
}

impl SharedWriteLog {
    /// Creates an empty log that covers these ranges of RAM. They are in ascending order.
    pub(crate) fn for_ranges(ranges: impl Iterator<Item = RamRange>) -> Result<Self, MemoryError> {
        let mut end = GuestAddress::default();
        for range in ranges {
            let invalid = || MemoryError::InvalidLayout { range };
            // Two regions must not share a word.
            if !range.start.is_aligned_to(COVERED_BY_WORD) {
                return Err(invalid());
            }
            end = range.start.checked_add(range.size).ok_or_else(invalid)?;
        }
        let covered = end.as_u64().saturating_add(ROOM.as_u64());
        let words = covered.div_ceil(BYTES_IN_WORD);
        let size = words.saturating_mul(WORD.as_u64());
        // A file is mapped in whole pages.
        let size = ByteSize::from_bytes(size.next_multiple_of(PAGE.as_u64()));
        let create = || {
            let file = create_memory_file("kiln-write-log", size, Pages::Small)?;
            let source = Source::File {
                file: &file,
                offset: 0,
                pages: Pages::Small,
            };
            let mapping = Mapping::new(source, size)?;
            mapping.advise()?;
            Ok((file, mapping))
        };
        let (file, mapping) = create().map_err(|source| MemoryError::Host {
            action: "create the write log for",
            size: ByteSize::from_bytes(covered),
            source,
        })?;
        Ok(Self {
            file,
            size,
            mapping,
            is_incomplete: AtomicBool::new(false),
        })
    }

    /// Returns the file for the other processes. Its size cannot change.
    #[must_use]
    pub fn file(&self) -> &File {
        &self.file
    }

    /// Returns the size of the file.
    #[must_use]
    pub fn size(&self) -> ByteSize {
        self.size
    }

    /// Records that another process may have written to the memory without an entry in the log. All
    /// pages then count as written once.
    pub fn count_all_as_written(&self) {
        self.is_incomplete.store(true, Ordering::Release);
    }

    /// Begins to take the entries since the previous call.
    pub(crate) fn take(&self) -> LoggedWrites<'_> {
        LoggedWrites {
            log: self,
            is_incomplete: self.is_incomplete.swap(false, Ordering::Acquire),
        }
    }
}

impl LoggedWrites<'_> {
    /// Moves the entries for a region to its bitmap, which has one word for each 256 KiB.
    pub(crate) fn add_to(&self, region: RamRange, pages: &mut [u64]) {
        let first = region.start.as_u64() / BYTES_IN_WORD;
        let mut remaining = region.size.as_u64().div_ceil(PAGE.as_u64());
        for (word, pages) in (first..).zip(pages) {
            let place = ByteSize::from_bytes(word.saturating_mul(WORD.as_u64()));
            // The log covers all regions.
            let mapping = &self.log.mapping;
            let logged = mapping.atomic_u64(place.as_usize(), take_word);
            let logged = logged.unwrap_or(!0);
            let logged = if self.is_incomplete { !0 } else { logged };
            // The other process can also set bits after the end of the region.
            let in_region = match remaining {
                PAGES_IN_WORD.. => !0,
                count => (1_u64 << count).wrapping_sub(1),
            };
            *pages |= logged & in_region;
            remaining = remaining.saturating_sub(PAGES_IN_WORD);
        }
    }
}

/// Replaces a word of the log by zero, and returns it. The caller then finds the content of the
/// pages that the other process wrote before it set their bits.
pub(crate) fn take_word(word: &AtomicU64) -> u64 {
    // Most words are zero, and a load is faster than a swap.
    match word.load(Ordering::Relaxed) {
        0 => 0,
        _ => word.swap(0, Ordering::Acquire),
    }
}

#[cfg(target_os = "linux")]
#[cfg(test)]
#[cfg(not(loom))]
mod tests {
    use std::os::unix::fs::FileExt;

    use super::*;
    use crate::{Backing, GuestMemory};

    /// Returns memory with regions at 0 and at 4 GiB, which tracks writes.
    fn memory() -> GuestMemory {
        let region = |start, pages: u64| RamRange {
            start: GuestAddress::new(start),
            size: ByteSize::from_bytes(0x1000 * pages),
        };
        let regions = [region(0, 128), region(4 << 30, 66)];
        let memory = GuestMemory::new(&regions, Backing::Memfd).unwrap();
        memory.track_written_pages();
        memory.open_write_log().unwrap();
        memory
    }

    /// Takes the written pages of both regions.
    fn take(memory: &GuestMemory) -> [Vec<u64>; 2] {
        let written = memory.take_written_pages().into_iter();
        let pages: Vec<_> = written.map(|written| written.pages).collect();
        pages.try_into().unwrap()
    }

    #[test]
    fn the_writes_of_other_processes_are_taken_once() {
        let memory = memory();
        let log = memory.write_log().unwrap();
        // Page 9, page 1 of the second region, and all pages from the last one on.
        for (address, bits) in [(0x9000_u64, 1_u8 << 1), (4 << 30, 0b10)] {
            let place = address / 0x1000 / 8;
            log.file().write_all_at(&[bits], place).unwrap();
        }
        let after_end = ((4 << 30) + 64 * 0x1000) / 0x1000 / 8;
        log.file().write_all_at(&[0b1111_1110], after_end).unwrap();
        memory.write_bytes(GuestAddress::new(0x1000), &[1]).unwrap();
        assert_eq!(take(&memory), [vec![1 << 9 | 1 << 1, 0], vec![0b10, 0b10]]);
        assert_eq!(take(&memory), [vec![0, 0], vec![0, 0]]);
    }

    #[test]
    fn all_pages_count_as_written_after_a_loss() {
        let memory = memory();
        memory.write_log().unwrap().count_all_as_written();
        assert_eq!(take(&memory), [vec![!0, !0], vec![!0, 0b11]]);
        assert_eq!(take(&memory), [vec![0, 0], vec![0, 0]]);
    }

    #[test]
    fn the_log_covers_memory_that_is_added_later() {
        let memory = memory();
        let log = memory.write_log().unwrap();
        assert_eq!(log.file().metadata().unwrap().len(), log.size().as_u64());
        let covered = log.size().as_u64() * 8 * 0x1000;
        assert!(covered >= (4 << 30) + ROOM.as_u64());
        assert!(log.file().set_len(0).is_err());
    }

    #[test]
    fn an_unaligned_region_is_refused() {
        let region = RamRange {
            start: GuestAddress::new(0x1000),
            size: ByteSize::from_kib(4),
        };
        let memory = GuestMemory::new(&[region], Backing::Memfd).unwrap();
        let error = memory.open_write_log().unwrap_err();
        assert!(matches!(error, MemoryError::InvalidLayout { .. }));
    }
}
