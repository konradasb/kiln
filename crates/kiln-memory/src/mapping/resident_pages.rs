//! The pages that the host has provided for a range.
//!
//! `mincore` needs no file, unlike the page table in `/proc`. It therefore also works in a jail,
//! and in a process that was forked after it was confined.

use std::io;
use std::ops::Range;

use kiln_units::ByteSize;
use rustix::system::sysinfo;

use super::{Kind, Mapping, PAGE_SIZE, Pages};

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
        let resident = match self.resident_ranges(offset, length)? {
            Ok(resident) => resident,
            Err(error) => return Some(Err(error)),
        };
        let sizes = resident.iter().map(ExactSizeIterator::len);
        Some(Ok(ByteSize::from_usize(
            sizes.fold(0, usize::saturating_add),
        )))
    }

    /// Returns the addresses of all pages that may contain other data than zeros, in ascending
    /// order. Returns `None` if they are unknown.
    ///
    /// `mincore` does not distinguish a page in swap space from a page that was never used. The
    /// pages are therefore only known if the host has no swap space.
    pub(crate) fn used_addresses(&self) -> Option<Vec<Range<u64>>> {
        let is_private = matches!(self.kind, Kind::Private(Pages::Transparent | Pages::Small));
        if !is_private || self.is_watched() || has_swap_space() {
            return None;
        }
        let used = self.resident_ranges(0, self.length)?.ok()?;
        // The removal of swap space brings its pages back, so none was missing if there is no swap
        // space now either.
        if has_swap_space() {
            return None;
        }
        let first = self.start.as_ptr().addr();
        let address = |offset| u64::try_from(first.checked_add(offset)?).ok();
        let used = used.into_iter();
        used.map(|used| Some(address(used.start)?..address(used.end)?))
            .collect()
    }

    /// Returns the offsets of the resident pages of a range, in ascending order. The range must
    /// consist of whole pages. Returns `None` if the mapping does not contain the range.
    fn resident_ranges(
        &self,
        offset: usize,
        length: usize,
    ) -> Option<io::Result<Vec<Range<usize>>>> {
        self.pointer(offset, length)?;
        let end = offset.checked_add(length)?;
        let mut pages = [0_u8; PAGES_AT_ONCE];
        let mut found: Vec<Range<usize>> = Vec::new();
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
            let addresses = (start..end).step_by(PAGE_SIZE);
            for (page, state) in addresses.zip(&pages) {
                if state & IS_RESIDENT == 0 {
                    continue;
                }
                let next = page.checked_add(PAGE_SIZE)?;
                match found.last_mut() {
                    Some(last) if last.end == page => last.end = next,
                    _ => found.push(page..next),
                }
            }
            start = start.checked_add(size)?;
        }
        Some(Ok(found))
    }
}

/// Returns whether the host has swap space.
fn has_swap_space() -> bool {
    sysinfo().totalswap > 0
}
