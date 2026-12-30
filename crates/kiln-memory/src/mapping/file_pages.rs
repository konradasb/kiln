//! File mappings, whose pages are read at the first access.
//!
//! The pages that guests only read exist once in the page cache of the host, regardless of the
//! number of guests. The writes to a snapshot file are private to each guest. The writes to an
//! attached file reach the file.

use std::fs::File;
use std::io;
use std::os::fd::BorrowedFd;

use kiln_units::ByteSize;
use rustix::mm::{MapFlags, ProtFlags, mmap, mmap_anonymous};

use super::lost_pages::Watch;
use super::{Kind, Mapping, PAGE_SIZE, Pages};
use crate::FileAccess;
use crate::host::{PageAdvice, advise};

impl Mapping {
    /// Maps a file of `content` bytes at the start of a new mapping of `size` bytes. The writes of
    /// a guest with write access go to the file. Zeros follow a read-only file.
    ///
    /// If the file becomes unreadable, an access finds zeros, and [`Self::has_lost_pages`] returns
    /// true before that.
    pub(crate) fn of_attached_file(
        file: &File,
        content: ByteSize,
        size: ByteSize,
        access: FileAccess,
    ) -> io::Result<Self> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
        let pages = content.as_usize().checked_next_multiple_of(PAGE_SIZE);
        let content = pages.filter(|content| *content > 0).ok_or_else(invalid)?;
        let mapping = Self::reserve(size.as_usize(), Kind::Shared(Pages::Transparent))?;
        let rest = mapping.length.checked_sub(content).ok_or_else(invalid)?;
        let protection = match access {
            FileAccess::ReadOnly => ProtFlags::READ,
            // Writes behind the end of the file would be lost.
            FileAccess::ReadWrite if rest > 0 => return Err(invalid()),
            FileAccess::ReadWrite => ProtFlags::READ | ProtFlags::WRITE,
        };
        let start = mapping.start.as_ptr().cast();
        let flags = MapFlags::FIXED | MapFlags::NORESERVE;
        // SAFETY: this replaces the start of the range that was just reserved, which nothing uses
        // yet. The check above ensures that `content` does not exceed the range.
        unsafe {
            mmap(
                start,
                content,
                protection,
                flags | MapFlags::SHARED,
                file,
                0,
            )
        }?;
        if rest > 0 {
            let start = mapping.pointer(content, rest).ok_or_else(invalid)?;
            let flags = flags | MapFlags::PRIVATE;
            // SAFETY: `pointer` checked that this is the rest of the reserved range, which nothing
            // uses yet.
            unsafe { mmap_anonymous(start.as_ptr().cast(), rest, protection, flags) }?;
        }
        mapping.keep_from_core_dumps()?;
        mapping.watch_for_losses()?;
        Ok(mapping)
    }

    /// Replaces `length` bytes from `offset` by a mapping of a file from `position`. All three must
    /// be page-aligned. Returns `None` without an effect if the range exceeds the mapping.
    ///
    /// The file must not change afterwards. If it becomes unreadable, an access finds zeros, and
    /// [`Self::has_lost_pages`] returns true before that.
    pub(crate) fn replace_with_file(
        &self,
        offset: usize,
        length: usize,
        file: &File,
        position: u64,
    ) -> Option<io::Result<()>> {
        let start = self.pointer(offset, length)?;
        let replace = || {
            // A file mapping consists of small pages, which cannot replace a part of a huge page.
            let is_replaceable =
                matches!(self.kind, Kind::Private(Pages::Transparent | Pages::Small));
            if !is_replaceable {
                return Err(io::ErrorKind::Unsupported.into());
            }
            self.watch_for_losses()?;
            let protection = ProtFlags::READ | ProtFlags::WRITE;
            let flags = MapFlags::FIXED | MapFlags::NORESERVE | MapFlags::PRIVATE;
            // SAFETY: `pointer` checked that the range is in the mapping. The memory is readable
            // and writable before and after this call. Its content may change at any time, so no
            // code relies on it.
            unsafe {
                let address = start.as_ptr().cast();
                mmap(address, length, protection, flags, file, position)?;
                advise(address, length, PageAdvice::ExcludeFromCoreDumps)?;
            }
            Ok(())
        };
        Some(replace())
    }

    /// Maps the pages of `length` bytes from `offset` for reading, on a best-effort basis. The
    /// range must be page-aligned. Returns `None` if the range exceeds the mapping.
    pub(crate) fn map_to_read(&self, offset: usize, length: usize) -> Option<()> {
        let start = self.pointer(offset, length)?;
        // After an error, the next read of the page repeats the operation and reports the cause.
        // SAFETY: `pointer` checked that the range is in the mapping, and the content does not
        // change.
        let _ = unsafe { advise(start.as_ptr().cast(), length, PageAdvice::MapToRead) };
        Some(())
    }

    /// Returns whether a page of a file could not be read.
    pub(crate) fn has_lost_pages(&self) -> bool {
        self.watch.get().is_some_and(Watch::has_seen_loss)
    }

    /// Returns whether pages of a file may still be lost.
    pub(crate) fn is_watched(&self) -> bool {
        self.watch.get().is_some()
    }

    /// Discards the record of lost pages, whose content is no longer needed.
    pub(crate) fn forget_lost_pages(&self) {
        if let Some(watch) = self.watch.get() {
            watch.forget_loss();
        }
    }

    /// Sets the file to signal when pages are lost, if the mapping has pages of a file.
    pub(crate) fn signal_losses_to(&self, signal: BorrowedFd<'_>) {
        if let Some(watch) = self.watch.get() {
            watch.signal_to(signal);
        }
    }

    /// Starts to watch for unreadable files, unless the mapping is already watched.
    fn watch_for_losses(&self) -> io::Result<()> {
        if self.watch.get().is_none() {
            let start = self.start.as_ptr().addr();
            // The mapping exists, so its end does not overflow.
            let watch = Watch::new(start..start.saturating_add(self.length))?;
            // File mappings are not created concurrently. If they were, one of the two watches for
            // the same range would be sufficient.
            let _ = self.watch.set(watch);
        }
        Ok(())
    }
}
