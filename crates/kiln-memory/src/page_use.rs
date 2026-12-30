//! Detection of the pages that a restored guest uses.
//!
//! The page table of this process provides the information. A page that was only read is a page of
//! the file, and a page that was written is a copy.
//!
//! At a read of a file page, the kernel also maps the surrounding pages in advance. The table would
//! then contain several times as many pages as were used. The kernel does not do this in a range
//! that a userfaultfd watches for writes. This module therefore registers one that protects
//! nothing, only for this side effect.
#![forbid(unsafe_code)]

use std::fs::File;
use std::ops::Range;
use std::os::fd::OwnedFd;

use kiln_units::ByteSize;
use rustix::fs::{Mode, OFlags};

use crate::address_range::address_range;
use crate::fault_file::{Origin, Watched, has_feature, open, register};
use crate::written_pages::PAGE;
use crate::{GuestMemory, MemoryError};

/// The page table file of the kernel, with 8 bytes for each page of this process.
const PAGE_TABLE: &str = "/proc/self/pagemap";

/// The size of an entry.
const ENTRY_SIZE: usize = size_of::<u64>();

/// The bit for a present page.
const IS_PRESENT: u64 = 1 << 63;

/// The bit for a page in swap space.
const IS_SWAPPED: u64 = 1 << 62;

/// The bit for a page of a file.
const IS_OF_FILE: u64 = 1 << 61;

/// The feature for write protection without a handler. It permits the registration of all kinds of
/// memory.
const FEATURE_NOBODY_WAITS: u64 = 1 << 15;

/// The number of entries for each read.
const ENTRIES_AT_ONCE: usize = 16 << 10;

/// The used pages. The page numbers start at the first region, without the gaps between regions, as
/// in [`GuestMemory::whole_file_size`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UsedPages {
    /// The pages that were only read, in ascending order.
    pub read: Vec<Range<u64>>,
    /// The pages that were written, in ascending order.
    pub written: Vec<Range<u64>>,
}

/// A monitor for the pages of guest memory that are used after its creation.
#[derive(Debug)]
pub struct PageUse {
    /// The memory.
    memory: GuestMemory,
    /// The page table file.
    table: File,
    /// The registration that prevents the mapping of surrounding pages.
    _watch: OwnedFd,
}

impl PageUse {
    /// Returns whether the kernel can report the used pages, or `None` if the host does not permit
    /// this process to find out.
    #[must_use]
    pub fn is_supported() -> Option<bool> {
        has_feature(FEATURE_NOBODY_WAITS)
    }

    /// Starts to monitor the memory. The memory must already be mapped from files
    /// ([`GuestMemory::map_whole_files`]), and must be unused.
    ///
    /// # Errors
    ///
    /// Fails if the host does not permit the operation, or if its kernel is older than Linux 6.7.
    pub fn begin(memory: &GuestMemory) -> Result<Self, MemoryError> {
        let size = ByteSize::from_bytes(memory.whole_file_size());
        let refused = |source: rustix::io::Errno| MemoryError::Host {
            action: "count the uses of",
            size,
            source: source.into(),
        };
        let flags = OFlags::RDONLY | OFlags::CLOEXEC;
        let table = rustix::fs::open(PAGE_TABLE, flags, Mode::empty()).map_err(refused)?;
        // No access blocks, so the file requires no privileges.
        let watch = open(FEATURE_NOBODY_WAITS, Origin::Programs).map_err(refused)?;
        for (range, _) in memory.regions() {
            let range = address_range(memory, range)?;
            register(&watch, range, Watched::Written).map_err(refused)?;
        }
        Ok(Self {
            memory: memory.clone(),
            table: table.into(),
            _watch: watch,
        })
    }

    /// Returns the pages that have been used so far.
    ///
    /// # Errors
    ///
    /// Fails if the page table cannot be read.
    pub fn pages(&self) -> Result<UsedPages, MemoryError> {
        let mut used = UsedPages::default();
        let mut first_page = 0_u64;
        for (range, _) in self.memory.regions() {
            let start = address_range(&self.memory, range)?
                .start
                .div_euclid(PAGE.as_u64());
            let count = range.size.as_u64().div_euclid(PAGE.as_u64());
            let read = self.add_entries(&mut used, start, first_page, count);
            read.map_err(|source| MemoryError::Host {
                action: "count the uses of",
                size: range.size,
                source: source.into(),
            })?;
            first_page = first_page.saturating_add(count);
        }
        Ok(used)
    }

    /// Processes the entries from `start`, the first of which is for `first_page`.
    fn add_entries(
        &self,
        used: &mut UsedPages,
        start: u64,
        first_page: u64,
        count: u64,
    ) -> rustix::io::Result<()> {
        let mut bytes = vec![0; ENTRIES_AT_ONCE.saturating_mul(ENTRY_SIZE)];
        let mut done = 0_u64;
        while done < count {
            let position = start.saturating_add(done).saturating_mul(8);
            let length = rustix::io::pread(&self.table, &mut bytes, position)?;
            let (entries, _) = bytes.get(..length).unwrap_or_default().as_chunks();
            if entries.is_empty() {
                // The memory is mapped, so the table has entries for all of it.
                return Err(rustix::io::Errno::IO);
            }
            for entry in entries {
                if done == count {
                    break;
                }
                used.add(first_page.saturating_add(done), u64::from_ne_bytes(*entry));
                done = done.saturating_add(1);
            }
        }
        Ok(())
    }
}

impl UsedPages {
    /// Adds a page if its entry marks it as used. Pages must be added in ascending order.
    fn add(&mut self, page: u64, entry: u64) {
        if entry & (IS_PRESENT | IS_SWAPPED) == 0 {
            return;
        }
        let ranges = if entry & IS_OF_FILE == 0 {
            &mut self.written
        } else {
            &mut self.read
        };
        let next = page.saturating_add(1);
        match ranges.last_mut() {
            Some(last) if last.end == page => last.end = next,
            _ => ranges.push(page..next),
        }
    }
}

#[cfg(test)]
mod tests {
    use rustix::fs::{MemfdFlags, memfd_create};

    use super::*;
    use crate::{Backing, RamRange};
    use kiln_units::GuestAddress;

    #[test]
    fn adjacent_entries_form_a_range() {
        let mut used = UsedPages::default();
        let file = IS_PRESENT | IS_OF_FILE;
        for (page, entry) in (0..).zip([file, file, IS_PRESENT, 0, IS_SWAPPED, IS_PRESENT, file]) {
            used.add(page, entry);
        }
        assert_eq!(used.read, [0..2, 6..7]);
        assert_eq!(used.written, [2..3, 4..6]);
    }

    // CI runs this test without privileges, which the monitor must not require.
    #[test]
    fn only_used_pages_are_counted() {
        let ram = |start, pages: u64| RamRange {
            start: GuestAddress::new(start),
            size: ByteSize::from_bytes(pages * 4096),
        };
        let layout = [ram(0, 512), ram(1 << 32, 40)];
        let memory = GuestMemory::new(&layout, Backing::Private).unwrap();
        // The file must be in the page cache. Otherwise there are no surrounding pages to map.
        let file = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
        let content = vec![7; 552 * 4096];
        rustix::io::pwrite(&file, &content, 0).unwrap();
        memory.map_whole_files([(&file, 0..552 * 4096)]).unwrap();
        let page_use = PageUse::begin(&memory).unwrap();
        assert_eq!(page_use.pages().unwrap(), UsedPages::default());
        for page in [3, 4, 100] {
            assert_eq!(
                memory.read::<u8>(GuestAddress::new(page * 4096)).unwrap(),
                7
            );
        }
        memory.write(GuestAddress::new(101 * 4096), &1_u8).unwrap();
        memory
            .write(GuestAddress::new((1 << 32) + 4096), &1_u8)
            .unwrap();
        let used = page_use.pages().unwrap();
        assert_eq!(used.read, [3..5, 100..101]);
        assert_eq!(used.written, [101..102, 513..514]);
    }
}
