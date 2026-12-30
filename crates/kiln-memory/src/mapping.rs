//! Mapping of guest memory into Kiln, and copies to and from it.
//!
//! The guest may write to a mapping at any time. It is therefore only accessed with atomic
//! operations and by the kernel, and never through a reference to ordinary data. `shared_copy`
//! describes what this guarantees.
#![expect(unsafe_code, reason = "guest memory is shared with the guest")]

mod allocation;
mod file_pages;
mod file_transfer;
mod huge_pages;
mod instruction_cache;
mod lost_pages;
#[cfg(kani)]
mod proofs;
mod resident_pages;
#[cfg(target_os = "macos")]
mod sent_copy;
mod shared_copy;

use std::fs::File;
use std::io;
use std::ptr::{self, NonNull};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};

pub(crate) use allocation::Pages;
use file_transfer::{read_file, write_file};
use kiln_units::ByteSize;
use lost_pages::Watch;
use rustix::io::Errno;
use rustix::mm::{MapFlags, ProtFlags, mmap, mmap_anonymous, munmap};
use shared_copy::{WORD, copy_in, copy_out, is_zero};

use crate::host::{GUEST_SEES_REPLACED_MEMORY, PAGE_SIZE, PageAdvice, advise, frozen_copy};
use crate::present_pages::PresentPages;

/// The alignment of huge pages, on x86-64 and on aarch64 with 4 KiB pages.
const HUGE_PAGE: usize = 2 << 20;

/// The source of a mapping.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Source<'file> {
    /// New private memory that consists of these pages.
    Private(Pages),
    /// A shared mapping of a file.
    File {
        /// The file.
        file: &'file File,
        /// The offset of the mapping in the file.
        offset: u64,
        /// The pages of the file.
        pages: Pages,
    },
}

/// Memory that is mapped and shared with the guest. It is unmapped on drop.
#[derive(Debug)]
pub(crate) struct Mapping {
    /// The first byte.
    start: NonNull<u8>,
    /// The size in bytes.
    length: usize,
    /// The owner of the pages.
    kind: Kind,
    /// The watch for unreadable files, if a part is mapped from one.
    watch: OnceLock<Watch>,
}

/// The owner of the pages of a mapping.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// This process. New pages are of this kind.
    Private(Pages),
    /// A file that consists of these pages.
    Shared(Pages),
}

impl Kind {
    /// Returns the pages.
    fn pages(self) -> Pages {
        let (Self::Private(pages) | Self::Shared(pages)) = self;
        pages
    }

    /// Returns the size of the largest page, and thus the alignment of the mapping.
    fn page_size(self) -> usize {
        self.pages().size()
    }

    /// Returns the advice that frees pages whose content is not needed.
    fn advice_to_forget(self) -> PageAdvice {
        match self {
            Self::Private(_) => PageAdvice::Discard,
            Self::Shared(_) => PageAdvice::RemoveFromFile,
        }
    }

    /// Returns the advice that zeroes pages.
    fn advice_to_clear(self) -> PageAdvice {
        match self {
            Self::Private(_) => PageAdvice::Clear,
            Self::Shared(_) => PageAdvice::RemoveFromFile,
        }
    }
}

// SAFETY: this value is the only owner of the mapping, so any thread may drop it, and the memory
// has no thread affinity.
unsafe impl Send for Mapping {}

// SAFETY: every method with `&self` accesses the memory only with atomic operations or through the
// kernel, so concurrent calls are not a data race. The content can change at any time, and callers
// must expect any value.
unsafe impl Sync for Mapping {}

impl Mapping {
    /// Maps `size` bytes of a source at an address that is aligned to a huge page. The size must
    /// be a multiple of the size of a reserved page.
    ///
    /// Regions have the same alignment in the guest address space. A huge page of the host can be a
    /// huge page in the guest page tables only if both are aligned.
    ///
    /// [`Self::advise`] must follow before the first access.
    pub(crate) fn new(source: Source<'_>, size: ByteSize) -> io::Result<Self> {
        let length = size.as_usize();
        match source {
            Source::Private(Pages::Reserved(page_size)) => {
                Self::of_reserved_pages(length, page_size, None)
            }
            Source::File {
                file,
                offset,
                pages: Pages::Reserved(page_size),
            } => Self::of_reserved_pages(length, page_size, Some((file, offset))),
            Source::Private(pages) => Self::of_new_memory(length, pages),
            Source::File {
                file,
                offset,
                pages,
            } => {
                let mapping = Self::reserve(length, Kind::Shared(pages))?;
                let start = mapping.start.as_ptr().cast();
                let protection = ProtFlags::READ | ProtFlags::WRITE;
                let flags = MapFlags::FIXED | MapFlags::NORESERVE | MapFlags::SHARED;
                // SAFETY: this replaces exactly the range that was just reserved, which nothing
                // uses yet.
                unsafe { mmap(start, length, protection, flags, file, offset) }?;
                Ok(mapping)
            }
        }
    }

    /// Requests the page size from the kernel, and excludes the mapping from core dumps.
    pub(crate) fn advise(&self) -> io::Result<()> {
        self.advise_page_size(self.kind.pages());
        self.keep_from_core_dumps()
    }

    /// Excludes the mapping from core dumps, because the guest memory is confidential.
    fn keep_from_core_dumps(&self) -> io::Result<()> {
        // SAFETY: this only changes the content of core dumps, and the range is the mapping of this
        // value.
        unsafe {
            advise(
                self.start.as_ptr().cast(),
                self.mapped_length(),
                PageAdvice::ExcludeFromCoreDumps,
            )
        }?;
        Ok(())
    }

    /// Excludes the mapping from forked processes.
    pub(crate) fn keep_from_forks(&self) -> io::Result<()> {
        // SAFETY: this does not affect the current process, and the range is the mapping of this
        // value.
        unsafe {
            advise(
                self.start.as_ptr().cast(),
                self.mapped_length(),
                PageAdvice::ExcludeFromForks,
            )
        }?;
        Ok(())
    }

    /// Reverses [`Self::keep_from_forks`].
    pub(crate) fn include_in_forks(&self) -> io::Result<()> {
        let start = self.start.as_ptr().cast();
        // SAFETY: this does not affect the current process, and the range is the mapping of this
        // value.
        unsafe { advise(start, self.mapped_length(), PageAdvice::IncludeInForks) }?;
        Ok(())
    }

    /// Maps `length` bytes of private memory. Linux 6.7 and later usually align a large mapping to
    /// a huge page. The address space must otherwise be reserved first, with three system calls
    /// instead of one.
    fn of_new_memory(length: usize, pages: Pages) -> io::Result<Self> {
        let protection = ProtFlags::READ | ProtFlags::WRITE;
        let flags = MapFlags::PRIVATE | MapFlags::NORESERVE;
        // SAFETY: without a fixed address, the kernel chooses a range without other mappings.
        let start = unsafe { mmap_anonymous(ptr::null_mut(), length, protection, flags) }?;
        let mapping = Self {
            start: NonNull::new(start.cast()).ok_or(io::ErrorKind::OutOfMemory)?,
            length,
            kind: Kind::Private(pages),
            watch: OnceLock::new(),
        };
        if mapping.start.align_offset(mapping.page_size()) == 0 {
            return Ok(mapping);
        }
        drop(mapping);
        let mapping = Self::reserve(length, Kind::Private(pages))?;
        mapping.replace_with_new_memory()?;
        Ok(mapping)
    }

    /// Reserves `length` bytes of address space, aligned to the size of the largest page. The range
    /// is not accessible.
    fn reserve(length: usize, kind: Kind) -> io::Result<Self> {
        let too_large = || io::Error::from(io::ErrorKind::OutOfMemory);
        let alignment = kind.page_size();
        let length_in_pages = length
            .checked_next_multiple_of(PAGE_SIZE)
            .ok_or_else(too_large)?;
        let reserved = length_in_pages
            .checked_add(alignment)
            .ok_or_else(too_large)?;
        // SAFETY: without a fixed address, the kernel chooses a range without other mappings.
        let first = unsafe {
            let flags = MapFlags::PRIVATE | MapFlags::NORESERVE;
            mmap_anonymous(ptr::null_mut(), reserved, ProtFlags::empty(), flags)
        }?;
        let first = NonNull::new(first.cast::<u8>()).ok_or_else(too_large)?;
        let before = first.align_offset(alignment).min(alignment);
        // SAFETY: the offset is at most `alignment`, and the mapping is longer than `length` by
        // at least this size.
        let start = unsafe { first.add(before) };
        let mapping = Self {
            start,
            length,
            kind,
            watch: OnceLock::new(),
        };
        let after = alignment.abs_diff(before);
        // SAFETY: the unmapped ranges are the parts of the reservation before and after the result,
        // to which no pointers exist.
        unsafe {
            if before > 0 {
                munmap(first.as_ptr().cast(), before)?;
            }
            if after > 0 {
                munmap(start.add(length_in_pages).as_ptr().cast(), after)?;
            }
        }
        Ok(mapping)
    }

    /// Returns a mapping with the current content, in which later writes to this one do not appear.
    /// Pages are copied at the first write to either of the two. Returns `None` if the host does
    /// not support this. Fails for shared memory.
    pub(crate) fn frozen_copy(&self) -> io::Result<Option<Self>> {
        if !matches!(self.kind, Kind::Private(_)) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let Some(start) = frozen_copy(self.start, self.mapped_length())? else {
            return Ok(None);
        };
        let copy = Self {
            start,
            length: self.length,
            kind: self.kind,
            watch: OnceLock::new(),
        };
        copy.keep_from_core_dumps()?;
        if self.is_watched() {
            copy.watch_for_losses()?;
        }
        Ok(Some(copy))
    }

    /// Returns the size of the whole pages that contain the mapping. It exceeds the size of the
    /// mapping if the pages of the host are larger than those of the guest.
    fn mapped_length(&self) -> usize {
        // The host has mapped this range, so its end does not overflow.
        self.length.next_multiple_of(PAGE_SIZE)
    }

    /// Returns whether the mapping consists of reserved huge pages.
    pub(crate) fn has_reserved_pages(&self) -> bool {
        matches!(self.kind.pages(), Pages::Reserved(_))
    }

    /// Returns the size of the largest page.
    pub(crate) fn page_size(&self) -> usize {
        self.kind.page_size()
    }

    /// Returns a pointer to the bytes from `offset` to `offset + length`, or `None` if the mapping
    /// does not contain all of them.
    pub(crate) fn pointer(&self, offset: usize, length: usize) -> Option<NonNull<u8>> {
        let end = offset.checked_add(length)?;
        if end > self.length {
            return None;
        }
        // SAFETY: the check above ensures that `offset` is at most the size of the mapping, so the
        // result is in the mapping or one past its end.
        Some(unsafe { self.start.add(offset) })
    }

    /// Copies the bytes at `offset` to `bytes`. Returns `None` without an effect if the mapping
    /// does not contain all of them.
    pub(crate) fn read(&self, offset: usize, bytes: &mut [u8]) -> Option<()> {
        let source = self.pointer(offset, bytes.len())?;
        // SAFETY: `pointer` checked that `bytes.len()` bytes are mapped at `source`. They remain
        // mapped while `self` is borrowed. All accesses of this program to a mapping are atomic.
        unsafe { copy_out(source, bytes) };
        Some(())
    }

    /// Copies `bytes` to `offset`. Returns `None` without an effect if the range exceeds the
    /// mapping.
    pub(crate) fn write(&self, offset: usize, bytes: &[u8]) -> Option<()> {
        let destination = self.pointer(offset, bytes.len())?;
        // SAFETY: `pointer` checked that `bytes.len()` bytes are mapped at `destination`. They
        // remain mapped while `self` is borrowed. All accesses of this program to a mapping are
        // atomic.
        unsafe { copy_in(bytes, destination) };
        Some(())
    }

    /// Like [`Self::write`], for instructions that the guest can already have executed.
    pub(crate) fn write_instructions(&self, offset: usize, bytes: &[u8]) -> Option<()> {
        self.write(offset, bytes)?;
        let start = self.pointer(offset, bytes.len())?;
        // SAFETY: `pointer` checked that `bytes.len()` bytes are mapped at `start`. They remain
        // mapped while `self` is borrowed.
        unsafe { instruction_cache::synchronise(start, bytes.len()) };
        Some(())
    }

    /// Reads `length` bytes from `position` of a file to `offset`. Returns `None` without an effect
    /// if the range exceeds the mapping.
    pub(crate) fn read_from_file(
        &self,
        offset: usize,
        length: usize,
        file: &File,
        position: u64,
    ) -> Option<io::Result<()>> {
        let destination = self.pointer(offset, length)?;
        // SAFETY: `pointer` checked that `length` bytes are mapped at `destination`. They remain
        // mapped while `self` is borrowed.
        Some(unsafe { read_file(file, position, destination, length) })
    }

    /// Writes `length` bytes from `offset` to `position` of a file. Returns `None` without an
    /// effect if the range exceeds the mapping.
    pub(crate) fn write_to_file(
        &self,
        offset: usize,
        length: usize,
        file: &File,
        position: u64,
    ) -> Option<io::Result<()>> {
        let source = self.pointer(offset, length)?;
        // SAFETY: `pointer` checked that `length` bytes are mapped at `source`. They remain mapped
        // while `self` is borrowed.
        Some(unsafe { write_file(file, position, source, length) })
    }

    /// Returns whether a range contains only zeros. Returns `None` if the range exceeds the
    /// mapping, or if `offset` or `length` is not a multiple of the word size.
    pub(crate) fn is_zero(&self, offset: usize, length: usize) -> Option<bool> {
        let words = self.pointer(offset, length)?.cast::<u64>();
        if !words.is_aligned() || !length.is_multiple_of(WORD) {
            return None;
        }
        let count = length / WORD;
        // SAFETY: `pointer` checked that `count` words are mapped at `words`, and the check above
        // ensures their alignment. All accesses of this program to a mapping are atomic.
        Some(unsafe { is_zero(words, count) })
    }

    /// Zeroes the whole mapping, and returns the pages to the host unless they are reserved.
    /// `present` avoids writes to unused reserved pages.
    pub(crate) fn clear(&self, present: Option<&PresentPages>) -> io::Result<()> {
        if self.has_reserved_pages() {
            return self.zero_present_pages(present);
        }
        // Freed pages of a file mapping would have the content of the file again.
        if self.is_watched() {
            return if GUEST_SEES_REPLACED_MEMORY {
                self.replace_with_new_memory()
            } else {
                self.zero_used_pages()
            };
        }
        let advice = self.kind.advice_to_clear();
        // SAFETY: the range is the mapping of this value, which remains mapped. The guest may also
        // change the content at any time, so no code relies on it.
        match unsafe { advise(self.start.as_ptr().cast(), self.mapped_length(), advice) } {
            // macOS cannot free the pages while a frozen copy shares them.
            Err(Errno::NOTSUP) if !GUEST_SEES_REPLACED_MEMORY => self.zero_used_pages(),
            cleared => Ok(cleared?),
        }
    }

    /// Returns the whole pages within `length` bytes from `offset` to the host, on a best-effort
    /// basis. Returns `None` if the range exceeds the mapping.
    ///
    /// The next access finds arbitrary content: zeros, or the content of the file that the pages
    /// were mapped from.
    pub(crate) fn forget(&self, offset: usize, length: usize) -> Option<()> {
        self.pointer(offset, length)?;
        let end = offset.checked_add(length)?;
        let first = offset.checked_next_multiple_of(PAGE_SIZE)?;
        let last = end.saturating_sub(end % PAGE_SIZE);
        if first < last {
            let start = self.pointer(first, last.abs_diff(first))?;
            // SAFETY: `pointer` checked that the range is in the mapping, which remains mapped. The
            // guest may also change the content at any time, so no code relies on it.
            let forgotten = unsafe {
                advise(
                    start.as_ptr().cast(),
                    last.abs_diff(first),
                    self.kind.advice_to_forget(),
                )
            };
            if let Err(error) = forgotten {
                log::debug!("the host did not free returned guest memory: {error}");
            }
        }
        Some(())
    }

    /// Calls `access` with the 16-bit number at `offset`, for an atomic access. Returns `None` if
    /// the number is outside the mapping, or if `offset` is odd.
    fn atomic_u16<T>(&self, offset: usize, access: impl FnOnce(&AtomicU16) -> T) -> Option<T> {
        let number = self.pointer(offset, size_of::<u16>())?.cast::<u16>();
        if !number.is_aligned() {
            return None;
        }
        // SAFETY: the checks above ensure that the number is aligned, and mapped for longer than
        // the lifetime of the reference. An `AtomicU16` permits concurrent changes, and the guest
        // performs them with single instructions.
        Some(access(unsafe { AtomicU16::from_ptr(number.as_ptr()) }))
    }

    /// Loads the number at `offset` with acquire ordering.
    pub(crate) fn load_acquire(&self, offset: usize) -> Option<u16> {
        self.atomic_u16(offset, |number| number.load(Ordering::Acquire))
    }

    /// Stores a number with release ordering.
    pub(crate) fn store_release(&self, offset: usize, value: u16) -> Option<()> {
        self.atomic_u16(offset, |number| number.store(value, Ordering::Release))
    }

    /// Replaces the 64-bit number at `offset` by zero, and returns it. Returns `None` if the number
    /// is outside the mapping, or if `offset` is not a multiple of its size.
    pub(crate) fn take_u64(&self, offset: usize) -> Option<u64> {
        let number = self.pointer(offset, size_of::<u64>())?.cast::<u64>();
        if !number.is_aligned() {
            return None;
        }
        // SAFETY: the checks above ensure that the number is aligned, and mapped for longer than
        // the lifetime of the reference. An `AtomicU64` permits concurrent changes.
        let number = unsafe { AtomicU64::from_ptr(number.as_ptr()) };
        // Most numbers are zero, and a load is faster than a swap.
        Some(match number.load(Ordering::Relaxed) {
            0 => 0,
            _ => number.swap(0, Ordering::Acquire),
        })
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // Another mapping may use the addresses as soon as they are free.
        self.watch.take();
        // SAFETY: the range is the mapping created in `new`. Every pointer to it that safe code can
        // use borrows this value.
        let unmapped = unsafe { munmap(self.start.as_ptr().cast(), self.mapped_length()) };
        debug_assert!(unmapped.is_ok(), "{unmapped:?}");
    }
}
