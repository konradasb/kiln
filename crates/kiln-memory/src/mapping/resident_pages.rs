//! The size of the memory that the host has provided for a range.
//!
//! `mincore` needs no file, unlike the page table in `/proc`. It therefore also works in a jail,
//! and in a process that was forked after it was confined.

use std::io;

use kiln_units::ByteSize;

use super::{Mapping, PAGE_SIZE};

/// The number of pages for one call. The kernel writes one byte for each.
const PAGES_AT_ONCE: usize = 4096;

/// The bit that is set for a resident page. The other bits are undefined.
const IS_RESIDENT: u8 = 1;

impl Mapping {
    /// Returns the size of the resident pages of a range, which must consist of whole pages.
    /// Returns `None` if the mapping does not contain the range.
    ///
    /// In a private mapping of a file, pages in the page cache of the host count as resident.
    pub(crate) fn resident_size(
        &self,
        offset: usize,
        length: usize,
    ) -> Option<io::Result<ByteSize>> {
        self.pointer(offset, length)?;
        let end = offset.checked_add(length)?;
        let mut pages = [0_u8; PAGES_AT_ONCE];
        let mut resident = ByteSize::ZERO;
        let mut start = offset;
        while start < end {
            let size = end
                .abs_diff(start)
                .min(PAGES_AT_ONCE.saturating_mul(PAGE_SIZE));
            let address = self.pointer(start, size)?;
            // SAFETY: the range is mapped, as `pointer` checked. The kernel writes one byte for
            // each page of the range, of which there are at most as many as `pages` has bytes.
            let result =
                unsafe { libc::mincore(address.as_ptr().cast(), size, pages.as_mut_ptr()) };
            if result != 0 {
                return Some(Err(io::Error::last_os_error()));
            }
            let count = pages
                .iter()
                .take(size.div_ceil(PAGE_SIZE))
                .filter(|page| **page & IS_RESIDENT != 0)
                .count();
            let found = ByteSize::from_bytes(u64::try_from(count.saturating_mul(PAGE_SIZE)).ok()?);
            resident = resident.checked_add(found)?;
            start = start.checked_add(size)?;
        }
        Some(Ok(resident))
    }
}
