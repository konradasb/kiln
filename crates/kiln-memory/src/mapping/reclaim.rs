//! Return of unused pages to the host.
//!
//! macOS keeps the content of freed private pages until it needs memory, and a snapshot would then
//! contain it. The pages are therefore zeroed first.

use std::io;
use std::ops::Range;

use kiln_units::ByteSize;

use super::allocation::ZEROS;
use super::{Mapping, whole_pages};
use crate::host::{KEEPS_FREED_CONTENT, PAGE_SIZE, PageAdvice, advise, has_private_content};

impl Mapping {
    /// Returns the whole pages within `length` bytes from `offset` to the host, on a best-effort
    /// basis. Returns `None` if the range exceeds the mapping.
    ///
    /// The next access finds arbitrary content: zeros, or the content of the file that the pages
    /// were mapped from.
    pub(crate) fn forget(&self, offset: usize, length: usize) -> Option<()> {
        self.pointer(offset, length)?;
        let Some(pages) = whole_pages(offset..offset.checked_add(length)?) else {
            return Some(());
        };
        if KEEPS_FREED_CONTENT {
            match self.pages_with_content(&pages) {
                Ok(used) => self.zero_and_free(&used),
                Err(error) => log_failure(&error),
            }
        } else {
            self.free(&pages);
        }
        Some(())
    }

    /// Like [`Self::forget`], but returns the size of the memory that the host regains.
    pub(crate) fn reclaim(&self, offset: usize, length: usize) -> Option<io::Result<ByteSize>> {
        self.pointer(offset, length)?;
        let Some(pages) = whole_pages(offset..offset.checked_add(length)?) else {
            return Some(Ok(ByteSize::ZERO));
        };
        Some(self.reclaim_pages(&pages))
    }

    /// Returns a range of whole pages to the host, and returns the size of the memory that the host
    /// regains.
    fn reclaim_pages(&self, pages: &Range<usize>) -> io::Result<ByteSize> {
        let used = self.pages_with_content(pages)?;
        let size = size_of_all(&used);
        if !KEEPS_FREED_CONTENT {
            self.free(pages);
            return Ok(size);
        }
        self.zero_and_free(&used);
        // macOS cannot free copied pages of a file, for example, and reports no error.
        let left = size_of_all(&self.pages_with_content(pages)?);
        Ok(size.checked_sub(left).unwrap_or(ByteSize::ZERO))
    }

    /// Zeroes and frees some ranges of whole pages, on a best-effort basis.
    fn zero_and_free(&self, used: &[Range<usize>]) {
        for range in used {
            // macOS refuses this if a frozen copy has shared the pages, even after its end, and for
            // copied pages of a file.
            let zeroed = self
                .advise_unneeded(range, PageAdvice::Clear)
                .or_else(|_| self.write_zeros(range.clone()));
            if let Err(error) = zeroed {
                log_failure(&error);
            }
            self.free(range);
        }
    }

    /// Frees a range of whole pages, on a best-effort basis.
    fn free(&self, pages: &Range<usize>) {
        if let Err(error) = self.advise_unneeded(pages, self.kind.advice_to_forget()) {
            log_failure(&error);
        }
    }

    /// Gives advice on a range of whole pages whose content is not needed.
    fn advise_unneeded(&self, pages: &Range<usize>, advice: PageAdvice) -> io::Result<()> {
        let start = self.pointer(pages.start, pages.len()).ok_or_else(beyond)?;
        // SAFETY: `pointer` checked that the range is in the mapping, which remains mapped. The
        // guest may also change the content at any time, so no code relies on it.
        Ok(unsafe { advise(start.as_ptr().cast(), pages.len(), advice) }?)
    }

    /// Returns the pages of a range that the host provides for this mapping.
    fn pages_with_content(&self, pages: &Range<usize>) -> io::Result<Vec<Range<usize>>> {
        self.pages_with(has_private_content, pages.start, pages.len())
            .unwrap_or_else(|| Err(beyond()))
    }

    /// Writes zeros to the pages of a range with other content. The range can begin and end within
    /// a page.
    pub(crate) fn write_zeros(&self, range: Range<usize>) -> io::Result<()> {
        let end = range.end.min(self.length);
        let mut offset = range.start;
        while offset < end {
            let in_page = offset % PAGE_SIZE;
            let page = offset.saturating_sub(in_page);
            let size = end.abs_diff(offset).min(PAGE_SIZE.abs_diff(in_page));
            // A write to a page of a file would allocate memory for its copy.
            let page_size = PAGE_SIZE.min(self.length.abs_diff(page));
            if self.is_zero(page, page_size) != Some(true) {
                let zeros = ZEROS.get(..size).ok_or_else(beyond)?;
                self.write(offset, zeros).ok_or_else(beyond)?;
            }
            offset = offset.saturating_add(size);
        }
        Ok(())
    }
}

/// Logs that the host has kept some memory.
fn log_failure(error: &io::Error) {
    log::debug!("the host did not free returned guest memory: {error}");
}

/// Returns the error for a range beyond the mapping.
fn beyond() -> io::Error {
    io::ErrorKind::InvalidInput.into()
}

/// Returns the total size of ranges without overlaps.
fn size_of_all(ranges: &[Range<usize>]) -> ByteSize {
    let sizes = ranges.iter().map(ExactSizeIterator::len);
    ByteSize::from_usize(sizes.fold(0, usize::saturating_add))
}
