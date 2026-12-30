//! The pages of new memory, and their allocation before the first use.

use std::fs::File;
use std::io;
use std::iter;
use std::ptr::{self, NonNull};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use kiln_units::ByteSize;
use rustix::io::Errno;
use rustix::mm::{MapFlags, ProtFlags, mmap, mmap_anonymous};

use super::{HUGE_PAGE, Kind, Mapping, PAGE_SIZE};
use crate::ReservedPageSize;
use crate::host::{PageAdvice, advise, flags_for_reserved_pages};
use crate::present_pages::PresentPages;

/// The pages of new memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Pages {
    /// Huge pages if the kernel has free ones, and small pages otherwise.
    Transparent,
    /// Small pages.
    Small,
    /// Huge pages from the pool of the host. Their number is reserved when the memory is mapped.
    Reserved(ReservedPageSize),
}

impl Pages {
    /// Returns the size of the largest page.
    pub(super) fn size(self) -> usize {
        match self {
            Self::Transparent | Self::Small => HUGE_PAGE,
            Self::Reserved(size) => size.size().as_usize(),
        }
    }
}

/// The zeros for [`Mapping::zero_present_pages`].
static ZEROS: [u8; 64 << 10] = [0; 64 << 10];

impl Mapping {
    /// Maps `length` bytes of reserved huge pages, and reserves all of them. Without this, the
    /// kernel would kill the process at the first access to a page if none is left. The memory is
    /// private, or shared from this offset of a file that consists of such pages.
    ///
    /// The kernel chooses the address, which is always aligned to the page size. If a request for a
    /// fixed address fails, the kernel leaves a gap there. Another thread could map memory in the
    /// gap before this one has cleaned up.
    pub(super) fn of_reserved_pages(
        length: usize,
        size: ReservedPageSize,
        file: Option<(&File, u64)>,
    ) -> io::Result<Self> {
        let pages = Pages::Reserved(size);
        let kind = file.map_or(Kind::Private(pages), |_| Kind::Shared(pages));
        if !length.is_multiple_of(kind.page_size()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let protection = ProtFlags::READ | ProtFlags::WRITE;
        let private = MapFlags::PRIVATE | flags_for_reserved_pages(size)?;
        let anywhere = ptr::null_mut();
        // SAFETY: without a fixed address, the kernel chooses a range without other mappings.
        let start = unsafe {
            match file {
                Some((file, offset)) => {
                    mmap(anywhere, length, protection, MapFlags::SHARED, file, offset)
                }
                None => mmap_anonymous(anywhere, length, protection, private),
            }
        }?;
        let start = NonNull::new(start.cast()).ok_or(io::ErrorKind::OutOfMemory)?;
        Ok(Self {
            start,
            length,
            kind,
            watch: OnceLock::new(),
        })
    }

    /// Writes zeros to all pages in the page table, or to the whole mapping if these are unknown.
    /// The pages stay allocated, because Linux before 6.9 frees huge pages without a new
    /// reservation. The next access to them could then fail.
    pub(super) fn zero_present_pages(&self, present: Option<&PresentPages>) -> io::Result<()> {
        let beyond = || io::Error::from(io::ErrorKind::InvalidInput);
        let start = ByteSize::from_usize(self.start.as_ptr().addr()).as_u64();
        let end = start.saturating_add(ByteSize::from_usize(self.length).as_u64());
        let all = start..end;
        let used = present.and_then(|pages| pages.among(&all));
        for range in used.unwrap_or_else(|| vec![all]) {
            let mut offset = ByteSize::from_bytes(range.start.abs_diff(start)).as_usize();
            let end = ByteSize::from_bytes(range.end.abs_diff(start)).as_usize();
            while offset < end {
                let size = ZEROS.len().min(end.abs_diff(offset));
                let zeros = ZEROS.get(..size).ok_or_else(beyond)?;
                self.write(offset, zeros).ok_or_else(beyond)?;
                offset = offset.saturating_add(size);
            }
        }
        Ok(())
    }

    /// Writes zeros to all pages with other content. The pages stay allocated.
    pub(super) fn zero_used_pages(&self) -> io::Result<()> {
        let beyond = || io::Error::from(io::ErrorKind::InvalidInput);
        let used = self.used_offsets();
        for range in used.unwrap_or_else(|| iter::once(0..self.length).collect()) {
            let end = range.end.min(self.length);
            for offset in range.step_by(PAGE_SIZE) {
                let size = PAGE_SIZE.min(end.abs_diff(offset));
                // A write to a page of a file would allocate memory for its copy.
                if self.is_zero(offset, size) != Some(true) {
                    let zeros = ZEROS.get(..size).ok_or_else(beyond)?;
                    self.write(offset, zeros).ok_or_else(beyond)?;
                }
            }
        }
        Ok(())
    }

    /// Replaces the whole mapping by new private memory, and thereby releases its files and pages.
    /// Fails for shared memory and reserved pages.
    pub(super) fn replace_with_new_memory(&self) -> io::Result<()> {
        let Kind::Private(pages @ (Pages::Transparent | Pages::Small)) = self.kind else {
            return Err(io::ErrorKind::Unsupported.into());
        };
        let start = self.start.as_ptr().cast();
        let protection = ProtFlags::READ | ProtFlags::WRITE;
        let flags = MapFlags::FIXED | MapFlags::PRIVATE | MapFlags::NORESERVE;
        // SAFETY: the range is the mapping of this value. The memory is readable and writable
        // after this call, and also before it unless nothing uses it yet. Its content may change at
        // any time, so no code relies on it.
        unsafe { mmap_anonymous(start, self.mapped_length(), protection, flags) }?;
        self.advise_page_size(pages);
        self.keep_from_core_dumps()
    }

    /// Requests these pages from the kernel for the whole mapping, unless they are reserved ones.
    pub(super) fn advise_page_size(&self, pages: Pages) {
        let advice = match pages {
            Pages::Transparent => PageAdvice::PreferHugePages,
            Pages::Small => PageAdvice::RequireSmallPages,
            Pages::Reserved(_) => return,
        };
        // Kernels without huge pages do not know this advice.
        // SAFETY: this only changes the size of the pages in the mapping.
        let _ = unsafe { advise(self.start.as_ptr().cast(), self.mapped_length(), advice) };
    }

    /// Allocates the pages of `length` bytes from `offset`, as a write would. Returns `None` if the
    /// range exceeds the mapping, and an error if the host has too little memory.
    ///
    /// On x86-64, the method first writes to the first byte of each huge page, which is usually
    /// sufficient. It then requests the missing pages from the host. The request alone would also
    /// work, but Linux holds the lock of the address space while it zeroes the pages, and no other
    /// thread could map memory.
    ///
    /// On aarch64, Linux 6.12 handles the page fault of an atomic access as one of a read. It maps
    /// its shared zero page, and splits the mapping into small pages at the first write. The
    /// request is therefore the only way to a huge page.
    pub(crate) fn touch(&self, offset: usize, length: usize) -> Option<io::Result<()>> {
        self.pointer(offset, length)?;
        let end = offset.checked_add(length)?;
        let page_size = self.page_size();
        let mut start = offset;
        while start < end {
            let next = start.checked_add(1)?.checked_next_multiple_of(page_size)?;
            let next = next.min(end);
            // The kernel kills the process if a write finds no reserved page, for example because
            // of a limit of the control group. The request reports an error instead.
            if cfg!(target_arch = "x86_64") && !self.has_reserved_pages() {
                self.touch_byte(start)?;
            }
            match self.populate(start, next.abs_diff(start)) {
                Ok(()) => {}
                // Linux before 5.14 does not support this request.
                Err(Errno::INVAL) => {
                    let pages = start.checked_next_multiple_of(PAGE_SIZE)?..next;
                    for page in pages.step_by(PAGE_SIZE) {
                        self.touch_byte(page)?;
                    }
                }
                Err(error) => return Some(Err(error.into())),
            }
            start = next;
        }
        Some(Ok(()))
    }

    /// Writes to a byte without a change of its value.
    fn touch_byte(&self, offset: usize) -> Option<()> {
        let byte = self.pointer(offset, 1)?;
        // SAFETY: `pointer` checked that the byte is mapped, and every address is aligned for a
        // byte. An atomic access may race with the guest.
        let byte = unsafe { AtomicU8::from_ptr(byte.as_ptr()) };
        // This writes a zero only if the byte is zero. Compilers would replace an addition of zero
        // by a load.
        let _ = byte.compare_exchange(0, 0, Ordering::Relaxed, Ordering::Relaxed);
        Some(())
    }

    /// Allocates all missing pages of a range.
    fn populate(&self, offset: usize, length: usize) -> Result<(), Errno> {
        let first = offset.saturating_sub(offset % PAGE_SIZE);
        let length = length.saturating_add(offset.abs_diff(first));
        let start = self.pointer(first, length).ok_or(Errno::INVAL)?;
        // SAFETY: `pointer` checked that the range is in the mapping, and the content does not
        // change.
        unsafe { advise(start.as_ptr().cast(), length, PageAdvice::Allocate) }
    }
}
