//! Files whose parts are mapped as private memory.
//!
//! macOS needs 0.1 to 0.6 ms for each private mapping of a file, because it examines all pages of
//! the file in the page cache. A copy-on-write copy of a part of such a mapping takes about 1 µs.
//! The file is therefore mapped once, and each part is a copy.

use std::fs::File;
use std::io;
use std::marker::PhantomData;
use std::ptr::{self, NonNull};

use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};

use super::address_space::replace_with_copy;

/// A file whose parts can be mapped as private memory.
#[derive(Debug)]
pub(crate) struct MappableFile<'file> {
    /// The start of the mapping of the file.
    start: NonNull<u8>,
    /// The size of the mapping.
    size: usize,
    /// The file, which must not change.
    file: PhantomData<&'file File>,
}

impl<'file> MappableFile<'file> {
    /// Prepares the file, of which the first `size` bytes can be mapped.
    pub(crate) fn new(file: &'file File, size: u64) -> io::Result<Self> {
        let size = usize::try_from(size).map_err(io::Error::other)?;
        let protection = ProtFlags::READ | ProtFlags::WRITE;
        // SAFETY: the kernel chooses a range without other mappings.
        let start = unsafe {
            mmap(
                ptr::null_mut(),
                size,
                protection,
                MapFlags::PRIVATE,
                file,
                0,
            )
        }?;
        let start = NonNull::new(start.cast()).ok_or(io::ErrorKind::OutOfMemory)?;
        Ok(Self {
            start,
            size,
            file: PhantomData,
        })
    }

    /// Replaces the mapping of `length` bytes from `start` by the content of the file from
    /// `position`. The first write to a page copies it.
    ///
    /// # Safety
    ///
    /// The caller must own the range, and no code may rely on its content.
    pub(crate) unsafe fn map(
        &self,
        start: NonNull<u8>,
        length: usize,
        position: u64,
    ) -> io::Result<()> {
        let offset = usize::try_from(position).map_err(io::Error::other)?;
        let end = offset.checked_add(length).filter(|end| *end <= self.size);
        end.ok_or(io::ErrorKind::InvalidInput)?;
        // SAFETY: the check above ensures that the source is in the mapping of this value. The
        // caller owns the range at `start`.
        unsafe { replace_with_copy(start, length, self.start.add(offset)) }
    }
}

impl Drop for MappableFile<'_> {
    fn drop(&mut self) {
        // SAFETY: this value owns the mapping, and gives no reference to it. The copies remain.
        let unmapped = unsafe { munmap(self.start.as_ptr().cast(), self.size) };
        if let Err(error) = unmapped {
            log::warn!("cannot unmap a snapshot file: {error}");
        }
    }
}
