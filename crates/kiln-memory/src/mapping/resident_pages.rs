//! The pages that the host has provided for a range.
//!
//! `mincore` needs no file, unlike the page table in `/proc`. It therefore also works in a jail,
//! and in a process that was forked after it was confined.

use std::io;
use std::ops::Range;

#[cfg(test)]
use kiln_units::ByteSize;

use super::{Kind, Mapping, PAGE_SIZE, Pages};
use crate::host::{PAGED_OUT, file_ranges, hides_swapped_pages};

/// The number of pages for one call. The kernel writes one byte for each.
const PAGES_AT_ONCE: usize = 4096;

/// The bit that is set for a resident page. Linux does not define the other bits.
const IS_RESIDENT: u8 = 1;

impl Mapping {
    /// Returns the size of the resident pages of a range, which must consist of whole pages.
    /// Returns `None` if the mapping does not contain the range.
    ///
    /// In a private mapping of a file, pages in the page cache of the host count as resident.
    #[cfg(test)]
    pub(crate) fn resident_size(
        &self,
        offset: usize,
        length: usize,
    ) -> Option<io::Result<ByteSize>> {
        let resident = match self.pages_with(|state| state & IS_RESIDENT != 0, offset, length)? {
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
    /// On Linux, `mincore` does not distinguish a page in swap space from a page that was never
    /// used. The pages are therefore only known if the host has no swap space.
    pub(crate) fn used_addresses(&self) -> Option<Vec<Range<u64>>> {
        let used = self.used_offsets()?.into_iter();
        let first = self.start.as_ptr().addr();
        let address = |offset| u64::try_from(first.checked_add(offset)?).ok();
        used.map(|used| Some(address(used.start)?..address(used.end)?))
            .collect()
    }

    /// Like [`Self::used_addresses`], with offsets into the mapping.
    pub(super) fn used_offsets(&self) -> Option<Vec<Range<usize>>> {
        let is_private = matches!(self.kind, Kind::Private(Pages::Transparent | Pages::Small));
        if !is_private {
            return None;
        }
        // An unread page of a file is not resident, but has content.
        let of_files = if self.is_watched() {
            self.offsets_of_files()?
        } else {
            Vec::new()
        };
        if hides_swapped_pages() {
            return None;
        }
        let is_used = |state| state & (IS_RESIDENT | PAGED_OUT) != 0;
        let used = self.pages_with(is_used, 0, self.length)?;
        let used = used.ok()?;
        // The removal of swap space brings its pages back, so none was missing if there is no swap
        // space now either.
        if hides_swapped_pages() {
            return None;
        }
        Some(union(used, of_files))
    }

    /// Returns the parts of the mapping that contain pages of files, or `None` if they are unknown.
    fn offsets_of_files(&self) -> Option<Vec<Range<usize>>> {
        let first = self.start.as_ptr().addr();
        let addresses = first..first.checked_add(self.mapped_length())?;
        let ranges = file_ranges(&addresses)?.into_iter();
        ranges
            .map(|range| Some(range.start.checked_sub(first)?..range.end.checked_sub(first)?))
            .collect()
    }

    /// Returns the offsets of the pages of a range whose state from `mincore` is `wanted`, in
    /// ascending order. The range must start at a page. Returns `None` if the mapping does not
    /// contain the range.
    pub(super) fn pages_with(
        &self,
        wanted: impl Fn(u8) -> bool,
        offset: usize,
        length: usize,
    ) -> Option<io::Result<Vec<Range<usize>>>> {
        self.pointer(offset, length)?;
        // macOS would round the address down, and write one more byte than `pages` has.
        if !offset.is_multiple_of(PAGE_SIZE) {
            return Some(Err(io::ErrorKind::InvalidInput.into()));
        }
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
            // each page of the range. It starts at a page, so there are at most as many as `pages`
            // has bytes.
            let result =
                unsafe { libc::mincore(address.as_ptr().cast(), size, pages.as_mut_ptr().cast()) };
            if result != 0 {
                return Some(Err(io::Error::last_os_error()));
            }
            let addresses = (start..end).step_by(PAGE_SIZE);
            for (page, state) in addresses.zip(&pages) {
                if !wanted(*state) {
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

/// Returns the union of two lists of ranges, both in ascending order without overlaps.
fn union(first: Vec<Range<usize>>, second: Vec<Range<usize>>) -> Vec<Range<usize>> {
    if second.is_empty() {
        return first;
    }
    let mut all = first;
    all.extend(second);
    all.sort_unstable_by_key(|range| range.start);
    let mut joined: Vec<Range<usize>> = Vec::with_capacity(all.len());
    for range in all {
        match joined.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => joined.push(range),
        }
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_union_has_no_overlaps() {
        let joined = union(vec![0..2, 4..5, 9..10], vec![1..4, 6..7, 9..12]);
        assert_eq!(joined, [0..5, 6..7, 9..12]);
        assert_eq!(union(vec![1..2, 2..3], Vec::new()), [1..2, 2..3]);
    }
}
