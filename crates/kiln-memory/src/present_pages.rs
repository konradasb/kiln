//! Detection of the pages that the host has provided.
//!
//! A guest never touches most of its memory. Reading 512 MiB of untouched memory to find out that
//! it contains zeros takes 45 ms on a small processor, because the host has to map each page. The
//! page table of the process provides the same information in 20 µs.
//!
//! This is only valid for memory that is private to this process. A page of shared memory can have
//! content that this process has not accessed yet. The file with the page table exists only on
//! Linux.
#![expect(unsafe_code, reason = "the kernel writes to a list that it is given")]

use std::fs::File;
use std::ops::Range;
use std::os::unix::fs::FileExt;
use std::process;

use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::ioctl::{Opcode, Updater, ioctl, opcode};

/// The page table file of the kernel.
const PAGE_TABLE: &str = "/proc/self/pagemap";

/// The page is in memory.
const IS_PRESENT: u64 = 1 << 3;

/// The page is in swap space or in migration.
const IS_SWAPPED: u64 = 1 << 4;

/// The page is the shared zero page, which is mapped for reads.
const IS_ZERO_PAGE: u64 = 1 << 5;

/// The page is part of a huge page that is mapped as one.
const IS_HUGE: u64 = 1 << 6;

/// The bit of an entry of the file for a page that only this process maps.
const IS_EXCLUSIVE: u64 = 1 << 56;

/// The bit of an entry of the file for a page of a file or of shared memory.
const IS_FROM_FILE: u64 = 1 << 61;

/// The bit of an entry of the file for a page in memory.
const IS_IN_MEMORY: u64 = 1 << 63;

/// The size of a page.
const PAGE_SIZE: u64 = 4096;

/// The number of pages in a huge page.
const PAGES_PER_HUGE_PAGE: usize = 512;

/// The size of an entry of the file.
const ENTRY_SIZE: usize = size_of::<u64>();

/// The pages that a scan searches for.
#[derive(Clone, Copy, Debug)]
enum Sought {
    /// Pages with their own content.
    Present,
    /// Pages that are part of a huge page.
    Huge,
}

/// The use of a range with the size of a huge page.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PieceUse {
    /// The range is a huge page of this process only.
    Huge,
    /// The range has small pages. All are in memory, and only this process maps them.
    Small,
    /// Another process maps a part of the range too.
    Shared,
    /// A part of the range is not in memory, or belongs to a file.
    Other,
}

/// The maximum number of ranges for one call.
const RANGES_AT_ONCE: usize = 256;

/// The parameters of a page table scan: `struct pm_scan_arg`.
#[derive(Debug)]
#[repr(C)]
struct Scan {
    /// The size of this structure.
    size: u64,
    /// The flags. Zero requests no changes.
    flags: u64,
    /// The first address.
    start: u64,
    /// The end address, exclusive.
    end: u64,
    /// The address at which the kernel stopped.
    stopped_at: u64,
    /// The address of the output array.
    ranges: *mut FoundRange,
    /// The number of elements in the output array.
    range_count: u64,
    /// The maximum number of pages, or zero for no limit.
    max_pages: u64,
    /// The categories with an inverted condition.
    inverted: u64,
    /// The categories that must all match.
    required: u64,
    /// The categories of which at least one must match.
    any_of: u64,
    /// The categories to report in the output.
    returned: u64,
}

/// A range of consecutive pages: `struct page_region`.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
struct FoundRange {
    /// The first address.
    start: u64,
    /// The end address, exclusive.
    end: u64,
    /// The categories of the pages.
    kinds: u64,
}

/// The ioctl number `PAGEMAP_SCAN`.
const SCAN: Opcode = opcode::read_write::<Scan>(b'f', 16);

/// The page table of this process.
#[derive(Debug)]
pub(crate) struct PresentPages {
    /// The file.
    table: File,
    /// The process that the file belongs to. A forked process inherits the file but has other
    /// pages.
    process: u32,
}

impl PresentPages {
    /// Opens the page table, if the host permits it.
    pub(crate) fn open() -> Option<Self> {
        let flags = OFlags::RDONLY | OFlags::CLOEXEC;
        let table = rustix::fs::open(PAGE_TABLE, flags, Mode::empty())
            .inspect_err(|error| log::debug!("cannot open {PAGE_TABLE}: {error}"))
            .ok()?;
        Some(Self {
            table: table.into(),
            process: process::id(),
        })
    }

    /// Returns the ranges of these addresses that have pages with their own content, in ascending
    /// order. All other pages are zeros, provided that the memory is new and private to this
    /// process. Returns `None` if the kernel is older than Linux 6.7, or in a forked process.
    pub(crate) fn among(&self, addresses: &Range<u64>) -> Option<Vec<Range<u64>>> {
        self.find(addresses, Sought::Present)
    }

    /// Returns the ranges of these addresses that consist of huge pages, in ascending order.
    /// Returns `None` in the same cases as [`Self::among`].
    pub(crate) fn huge_among(&self, addresses: &Range<u64>) -> Option<Vec<Range<u64>>> {
        self.find(addresses, Sought::Huge)
    }

    /// Returns the use of the range at `start`, which has the size and the alignment of a huge
    /// page. Returns `None` in the same cases as [`Self::among`].
    pub(crate) fn use_of(&self, start: u64) -> Option<PieceUse> {
        let size = PAGE_SIZE.checked_mul(u64::try_from(PAGES_PER_HUGE_PAGE).ok()?)?;
        let range = start..start.checked_add(size)?;
        let is_huge = self.huge_among(&range)?.first() == Some(&range);
        let mut entries = [0; PAGES_PER_HUGE_PAGE * ENTRY_SIZE];
        let position = start.checked_div(PAGE_SIZE)?.checked_mul(8)?;
        self.table
            .read_exact_at(&mut entries, position)
            .inspect_err(|error| log::debug!("cannot read the page table: {error}"))
            .ok()?;
        let (entries, _) = entries.as_chunks::<ENTRY_SIZE>();
        let entries = entries.iter().map(|entry| u64::from_ne_bytes(*entry));
        // The bits that all entries have, and those that at least one has.
        let (all, any) = entries.fold((u64::MAX, 0), |(all, any), entry| {
            (all & entry, any | entry)
        });
        Some(if all & IS_IN_MEMORY == 0 || any & IS_FROM_FILE != 0 {
            PieceUse::Other
        } else if all & IS_EXCLUSIVE == 0 {
            PieceUse::Shared
        } else if is_huge {
            PieceUse::Huge
        } else {
            PieceUse::Small
        })
    }

    /// Returns the ranges of these addresses that have the sought pages.
    fn find(&self, addresses: &Range<u64>, sought: Sought) -> Option<Vec<Range<u64>>> {
        if process::id() != self.process {
            return None;
        }
        let mut present = Vec::new();
        let mut next = addresses.start;
        while next < addresses.end {
            let mut found = [FoundRange::default(); RANGES_AT_ONCE];
            let (count, stopped_at) = self
                .scan(next..addresses.end, sought, &mut found)
                .inspect_err(|error| log::debug!("cannot scan the page table: {error}"))
                .ok()?;
            let found = found.iter().take(count);
            present.extend(found.map(|range| range.start..range.end));
            if stopped_at <= next {
                return None;
            }
            next = stopped_at;
        }
        Some(present)
    }

    /// Finds the first of these ranges. Returns their number, and the address at which the scan
    /// stopped.
    fn scan(
        &self,
        addresses: Range<u64>,
        sought: Sought,
        found: &mut [FoundRange; RANGES_AT_ONCE],
    ) -> Result<(usize, u64), Errno> {
        let (required, any_of) = match sought {
            Sought::Present => (0, IS_PRESENT | IS_SWAPPED),
            Sought::Huge => (IS_HUGE, IS_PRESENT),
        };
        let mut scan = Scan {
            size: u64::try_from(size_of::<Scan>()).unwrap_or(0),
            flags: 0,
            start: addresses.start,
            end: addresses.end,
            stopped_at: 0,
            ranges: found.as_mut_ptr(),
            range_count: u64::try_from(RANGES_AT_ONCE).unwrap_or(0),
            max_pages: 0,
            inverted: IS_ZERO_PAGE,
            // The condition for the zero page is inverted.
            required: required | IS_ZERO_PAGE,
            any_of,
            returned: any_of,
        };
        // SAFETY: the ioctl takes a `struct pm_scan_arg` and writes to it, and to the output array,
        // whose size matches that of `found`. It changes no page.
        unsafe { ioctl(&self.table, Updater::<SCAN, _>::new(&mut scan)) }?;
        // The return value of the ioctl is the number of ranges, which `Updater` does not provide.
        // The unused elements keep their initial value, and no reported range is empty.
        let count = found.iter().take_while(|range| range.end > range.start);
        Ok((count.count(), scan.stopped_at))
    }
}

#[cfg(target_os = "linux")]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_table_of_another_process_is_not_used() {
        let pages = PresentPages::open().unwrap();
        assert!(pages.among(&(0..4096)).is_some());
        let of_another = PresentPages {
            process: 0,
            ..pages
        };
        assert_eq!(of_another.among(&(0..4096)), None);
    }
}
