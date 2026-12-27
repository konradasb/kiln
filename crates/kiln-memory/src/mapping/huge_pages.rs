//! Conversion of small pages into a huge page.

use std::io;
use std::ops::Range;

use super::{HUGE_PAGE, Kind, Mapping, Pages};
use crate::Repair;

/// The advice to copy small pages into a huge page now. `libc` does not define it for musl.
const MADV_COLLAPSE: libc::c_int = 25;

impl Mapping {
    /// Returns the addresses in this process, if the mapping consists of private memory for which
    /// the kernel chooses the page size.
    pub(crate) fn splittable_addresses(&self) -> Option<Range<u64>> {
        let Kind::Private(Pages::Transparent) = self.kind else {
            return None;
        };
        let start = u64::try_from(self.start.addr().get()).ok()?;
        Some(start..start.checked_add(u64::try_from(self.length).ok()?)?)
    }

    /// Copies the small pages at `offset` into a huge page. Returns `None` if the range exceeds the
    /// mapping.
    pub(crate) fn collapse(&self, offset: usize) -> Option<Repair> {
        let start = self.pointer(offset, HUGE_PAGE)?;
        // SAFETY: `pointer` checked that the range is in the mapping. The kernel moves the content
        // to another physical page, and blocks all accesses in the meantime.
        let result = unsafe { libc::madvise(start.as_ptr().cast(), HUGE_PAGE, MADV_COLLAPSE) };
        if result == 0 {
            return Some(Repair::Done);
        }
        let error = io::Error::last_os_error();
        log::debug!("cannot make a huge page: {error}");
        Some(match error.raw_os_error() {
            // A device is using a page, or the host has no free huge page.
            Some(libc::EAGAIN | libc::EBUSY | libc::ENOMEM) => Repair::NotYet,
            _ => Repair::Impossible,
        })
    }
}
