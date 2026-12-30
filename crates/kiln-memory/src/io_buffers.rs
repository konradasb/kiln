//! Buffer lists in guest memory for vectored I/O.
//!
//! A device often transfers data between a file and many buffers of the guest with a single system
//! call. The buffer list for the kernel is kept across several calls, together with the memory, so
//! that its addresses remain valid.

use std::io;
use std::ops::Range;
use std::os::fd::{AsFd, AsRawFd};
use std::ptr;

use kiln_units::{ByteSize, GuestAddress};

use crate::written_pages::PAGE;
use crate::{AttachedFile, FileAccess, GuestMemory, MemoryError};

/// An element without a buffer.
const UNUSED: libc::iovec = libc::iovec {
    iov_base: ptr::null_mut(),
    iov_len: 0,
};

/// Validated buffers in guest memory for vectored system calls. The kernel accepts at most 1024
/// buffers per call.
#[derive(Debug)]
pub struct IoBuffers {
    /// The memory, whose RAM remains mapped for as long as this value exists.
    memory: GuestMemory,
    /// The attached files that contain buffers. They can be detached from the memory at any time,
    /// and remain mapped until the list is empty.
    files: Vec<AttachedFile>,
    /// The buffers as addresses in this process, after an unused element. The first buffers may
    /// already be removed. The element before the others is therefore always free, and holds the
    /// head in [`Self::write_after`] and [`Self::read_after`].
    vectors: Vec<libc::iovec>,
    /// The guest addresses of the buffers.
    addresses: Vec<GuestAddress>,
    /// The number of removed buffers.
    removed: usize,
}

// SAFETY: only the pointers in `vectors` prevent the automatic implementation. They are addresses
// in `memory` and `files`, which any thread may use.
unsafe impl Send for IoBuffers {}

impl IoBuffers {
    /// Returns an empty list.
    #[must_use]
    pub fn new(memory: GuestMemory) -> Self {
        Self {
            memory,
            files: Vec::new(),
            vectors: vec![UNUSED],
            addresses: Vec::new(),
            removed: 0,
        }
    }

    /// Appends a buffer.
    ///
    /// # Errors
    ///
    /// Fails if the buffer is not entirely in RAM or in an attached file.
    pub fn push(&mut self, address: GuestAddress, size: ByteSize) -> Result<(), MemoryError> {
        // The kernel returns an error for a write to a read-only file.
        let place = self
            .memory
            .place_of_data(address, size, FileAccess::ReadOnly)?;
        let start = place.mapping().pointer(place.offset, size.as_usize());
        let start = start.ok_or(MemoryError::OutOfBounds { address, size })?;
        self.vectors.push(libc::iovec {
            iov_base: start.as_ptr().cast(),
            iov_len: size.as_usize(),
        });
        self.addresses.push(address);
        if let Some(file) = place.into_file()
            && !self.files.iter().any(|known| known.is_same(&file))
        {
            self.files.push(file);
        }
        Ok(())
    }

    /// Appends the memory at these positions of the whole-memory file. This can be several buffers.
    ///
    /// # Errors
    ///
    /// Fails if the file does not have all of these positions.
    pub fn push_part_of_whole_file(&mut self, positions: Range<u64>) -> Result<(), MemoryError> {
        let expected = positions.end.saturating_sub(positions.start);
        let memory = self.memory.clone();
        let mut size = 0_u64;
        for part in memory.parts_of_whole_file(positions.clone()) {
            self.push(part.start, part.size)?;
            size = size.saturating_add(part.size.as_u64());
        }
        if size == expected {
            return Ok(());
        }
        Err(MemoryError::OutOfBounds {
            address: GuestAddress::new(positions.start),
            size: ByteSize::from_bytes(expected),
        })
    }

    /// Removes the first `size` bytes, after a transfer of a part of the content.
    pub fn advance(&mut self, size: ByteSize) {
        let mut left = size.as_usize();
        while let (Some(vector), Some(address)) = (
            self.vectors.get_mut(self.removed.saturating_add(1)),
            self.addresses.get_mut(self.removed),
        ) {
            if vector.iov_len > left {
                // The result is still within the buffer.
                vector.iov_base = vector.iov_base.wrapping_byte_add(left);
                vector.iov_len = vector.iov_len.saturating_sub(left);
                let next = address.checked_add(ByteSize::from_usize(left));
                *address = next.unwrap_or(*address);
                return;
            }
            left = left.saturating_sub(vector.iov_len);
            self.remove_front(1);
        }
    }

    /// Removes this many buffers from the front.
    pub fn remove_front(&mut self, count: usize) {
        self.removed = self.removed.saturating_add(count).min(self.addresses.len());
        // Moving the remaining buffers each time would cost more than the system call.
        if self.removed >= self.vectors().len() {
            self.vectors.drain(1..=self.removed);
            self.addresses.drain(..self.removed);
            self.removed = 0;
        }
        if self.vectors().is_empty() {
            self.files.clear();
        }
    }

    /// Removes all buffers. A list that is kept for later must be cleared after the transfer,
    /// because its buffers can be in an attached file, which would otherwise remain mapped.
    pub fn clear(&mut self) {
        self.vectors.truncate(1);
        self.files.clear();
        self.addresses.clear();
        self.removed = 0;
    }

    /// Returns the buffers as `iovec` structures. The addresses remain valid until the list is
    /// empty, even after buffers are added or some are removed. They must not be converted to
    /// references, because the guest can change the content.
    #[must_use]
    pub fn vectors(&self) -> &[libc::iovec] {
        let first = self.removed.saturating_add(1);
        self.vectors.get(first..).unwrap_or_default()
    }

    /// Marks the first `size` bytes of the buffers as written by the kernel. It must be called
    /// after each such system call has completed.
    pub fn mark_written(&self, size: ByteSize) {
        self.mark_first_written(usize::MAX, size);
    }

    /// Like [`Self::mark_written`], for at most the first `count` buffers.
    fn mark_first_written(&self, count: usize, size: ByteSize) {
        if !self.memory.tracks_written_pages() {
            return;
        }
        let mut left = size;
        let addresses = self.addresses.iter().skip(self.removed);
        for (vector, address) in self.vectors().iter().zip(addresses).take(count) {
            if left == ByteSize::ZERO {
                break;
            }
            let written = ByteSize::from_usize(vector.iov_len).min(left);
            // The range marks its pages on drop, which is immediate. Writes to an attached file,
            // for which this call fails, are not tracked.
            drop(self.memory.writable_host_range(*address, written));
            left = left.checked_sub(written).unwrap_or(ByteSize::ZERO);
        }
    }

    /// Reads from a file into the buffers, and excess data into `overflow`. Returns the total
    /// number of bytes read.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read, or if a non-blocking file has no data.
    pub fn read_from(&mut self, file: impl AsFd, overflow: &mut [u8]) -> io::Result<ByteSize> {
        self.read_into_first(usize::MAX, file, overflow)
    }

    /// Like [`Self::read_from`], but uses at most the first `count` buffers. The kernel validates
    /// the whole list, so a short list is faster if little data is expected.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read, or if a non-blocking file has no data.
    pub fn read_into_first(
        &mut self,
        count: usize,
        file: impl AsFd,
        overflow: &mut [u8],
    ) -> io::Result<ByteSize> {
        let count = count.min(self.vectors().len());
        let end = self.removed.saturating_add(1).saturating_add(count);
        self.vectors.push(libc::iovec {
            iov_base: overflow.as_mut_ptr().cast(),
            iov_len: overflow.len(),
        });
        let last = self.vectors.len().saturating_sub(1);
        // The buffer after the others makes room for `overflow` until the call has returned.
        self.vectors.swap(end, last);
        let vectors = self.vectors();
        // The system call fails if the count exceeds the limit of the kernel.
        let vector_count = libc::c_int::try_from(count.saturating_add(1));
        let vector_count = vector_count.unwrap_or(libc::c_int::MAX);
        let file = file.as_fd().as_raw_fd();
        // SAFETY: there are at least `vector_count` vectors. Each except the last is a validated
        // range of guest memory, which `self` keeps mapped. No reference to it exists, so the
        // kernel may write to it. The last vector is `overflow`, which is borrowed exclusively.
        let result = unsafe { libc::readv(file, vectors.as_ptr(), vector_count) };
        let size = transferred(result);
        self.vectors.swap(end, last);
        self.vectors.pop();
        if let Ok(size) = size {
            self.mark_first_written(count, size);
        }
        size
    }

    /// Reads from this position of a file into the buffers. Returns the number of bytes read.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read, or the position is invalid.
    pub fn read_from_position(&mut self, file: impl AsFd, position: u64) -> io::Result<ByteSize> {
        let vectors = self.vectors();
        let count = libc::c_int::try_from(vectors.len()).unwrap_or(libc::c_int::MAX);
        let file = file.as_fd().as_raw_fd();
        // SAFETY: there are at least `count` vectors. Each is a validated range of guest memory,
        // which `self` keeps mapped. No reference to it exists, so the kernel may write to it.
        let result = unsafe { libc::preadv(file, vectors.as_ptr(), count, file_offset(position)?) };
        let size = transferred(result)?;
        self.mark_written(size);
        Ok(size)
    }

    /// Returns the total size of the buffers.
    #[must_use]
    pub fn size(&self) -> ByteSize {
        let sizes = self.vectors().iter().map(|vector| vector.iov_len);
        ByteSize::from_usize(sizes.fold(0, usize::saturating_add))
    }

    /// Copies `content` into the buffers, and the excess into `overflow`. Returns the size of
    /// `content`, even if some of it was dropped because both are full.
    ///
    /// # Errors
    ///
    /// Fails if guest memory was lost.
    pub fn fill_from(
        &self,
        mut content: &[u8],
        overflow: &mut [u8],
    ) -> Result<ByteSize, MemoryError> {
        let size = ByteSize::from_usize(content.len());
        let addresses = self.addresses.iter().skip(self.removed);
        for (vector, address) in self.vectors().iter().zip(addresses) {
            let (front, rest) = content.split_at(content.len().min(vector.iov_len));
            self.memory.write_bytes(*address, front)?;
            content = rest;
            if content.is_empty() {
                return Ok(size);
            }
        }
        let count = content.len().min(overflow.len());
        let (front, _) = content.split_at(count);
        if let Some(place) = overflow.get_mut(..count) {
            place.copy_from_slice(front);
        }
        Ok(size)
    }

    /// Copies the first bytes of the content to `bytes`, which is not larger than the buffers.
    ///
    /// # Errors
    ///
    /// Fails if guest memory was lost.
    pub fn read_front(&self, mut bytes: &mut [u8]) -> Result<(), MemoryError> {
        let addresses = self.addresses.iter().skip(self.removed);
        for (vector, address) in self.vectors().iter().zip(addresses) {
            let count = bytes.len().min(vector.iov_len);
            let (front, rest) = bytes.split_at_mut(count);
            self.memory.read_bytes(*address, front)?;
            bytes = rest;
            if bytes.is_empty() {
                break;
            }
        }
        Ok(())
    }

    /// Appends the content of the buffers to `bytes`, except for the first `skipped` bytes.
    ///
    /// # Errors
    ///
    /// Fails if guest memory was lost.
    pub fn append_to(&self, skipped: ByteSize, bytes: &mut Vec<u8>) -> Result<(), MemoryError> {
        let mut skipped = skipped;
        let addresses = self.addresses.iter().skip(self.removed);
        for (vector, address) in self.vectors().iter().zip(addresses) {
            let size = ByteSize::from_usize(vector.iov_len);
            let offset = skipped.min(size);
            skipped = skipped.checked_sub(offset).unwrap_or(ByteSize::ZERO);
            let (Some(address), Some(count)) =
                (address.checked_add(offset), size.checked_sub(offset))
            else {
                continue;
            };
            let start = bytes.len();
            bytes.resize(start.saturating_add(count.as_usize()), 0);
            self.memory
                .read_bytes(address, bytes.get_mut(start..).unwrap_or_default())?;
        }
        Ok(())
    }

    /// Waits until the content of the buffers has arrived, which is immediate unless memory is
    /// withheld. It must be called before each system call that reads the buffers.
    ///
    /// # Errors
    ///
    /// Fails if guest memory was lost, either in the buffers or in the descriptors that were read
    /// to find them.
    pub fn wait_for_content(&self) -> Result<(), MemoryError> {
        // The content of a file is never withheld. However, an earlier access can have found a lost
        // page, which contains zeros since then. The file may also have been detached.
        self.files
            .iter()
            .try_for_each(AttachedFile::check_content)?;
        if !self.memory.is_withheld() {
            return Ok(());
        }
        let addresses = self.addresses.iter().skip(self.removed);
        for (vector, address) in self.vectors().iter().zip(addresses) {
            let end = address.checked_add(ByteSize::from_usize(vector.iov_len));
            // One byte of each page is sufficient, because content arrives in whole pages.
            let mut next = Some(*address);
            while let Some(byte) = next.filter(|next| Some(*next) < end) {
                self.memory.read::<u8>(byte)?;
                let last_of_page = byte.as_u64() | PAGE.as_u64().saturating_sub(1);
                next = last_of_page.checked_add(1).map(GuestAddress::new);
            }
        }
        self.memory.check_content()
    }

    /// Writes `head` and then the buffers to a file with a single system call. Returns the number
    /// of bytes written.
    ///
    /// # Errors
    ///
    /// Fails under the same conditions as [`Self::write_to`].
    pub fn write_after(&mut self, head: &[u8], file: impl AsFd) -> io::Result<ByteSize> {
        self.wait_for_content().map_err(io::Error::other)?;
        // The kernel only reads `head`.
        if let Some(free) = self.vectors.get_mut(self.removed) {
            *free = libc::iovec {
                iov_base: head.as_ptr().cast_mut().cast(),
                iov_len: head.len(),
            };
        }
        let vectors = self.vectors.get(self.removed..).unwrap_or_default();
        let count = libc::c_int::try_from(vectors.len()).unwrap_or(libc::c_int::MAX);
        let file = file.as_fd().as_raw_fd();
        // SAFETY: there are at least `count` vectors. The first is `head`, which is borrowed. Each
        // other vector is a validated range of guest memory, which `self` keeps mapped. The
        // kernel only reads the vectors, and tolerates concurrent changes by the guest.
        let result = unsafe { libc::writev(file, vectors.as_ptr(), count) };
        transferred(result)
    }

    /// Reads from a file into `head` and then into the buffers with a single system call. Returns
    /// the total number of bytes read.
    ///
    /// # Errors
    ///
    /// Fails under the same conditions as [`Self::read_from`].
    pub fn read_after(&mut self, head: &mut [u8], file: impl AsFd) -> io::Result<ByteSize> {
        if let Some(free) = self.vectors.get_mut(self.removed) {
            *free = libc::iovec {
                iov_base: head.as_mut_ptr().cast(),
                iov_len: head.len(),
            };
        }
        let vectors = self.vectors.get(self.removed..).unwrap_or_default();
        let count = libc::c_int::try_from(vectors.len()).unwrap_or(libc::c_int::MAX);
        let file = file.as_fd().as_raw_fd();
        // SAFETY: there are at least `count` vectors. The first is `head`, which is borrowed
        // exclusively. Each other vector is a validated range of guest memory, which `self` keeps
        // mapped. No reference to it exists, so the kernel may write to it.
        let size = transferred(unsafe { libc::readv(file, vectors.as_ptr(), count) })?;
        let head = ByteSize::from_usize(head.len());
        self.mark_written(size.checked_sub(head).unwrap_or(ByteSize::ZERO));
        Ok(size)
    }

    /// Writes the buffers to a file. Returns the number of bytes written.
    ///
    /// # Errors
    ///
    /// Fails if guest memory was lost, if the file cannot be written, or if a non-blocking file
    /// does not accept data.
    pub fn write_to(&self, file: impl AsFd) -> io::Result<ByteSize> {
        self.wait_for_content().map_err(io::Error::other)?;
        let vectors = self.vectors();
        let count = libc::c_int::try_from(vectors.len()).unwrap_or(libc::c_int::MAX);
        let file = file.as_fd().as_raw_fd();
        // SAFETY: there are at least `count` vectors. Each is a validated range of guest memory,
        // which `self` keeps mapped. The kernel only reads them, and tolerates concurrent
        // changes by the guest.
        let result = unsafe { libc::writev(file, vectors.as_ptr(), count) };
        transferred(result)
    }

    /// Writes the buffers to this position of a file. Returns the number of bytes written.
    ///
    /// # Errors
    ///
    /// Fails if guest memory was lost, if the file cannot be written, or if the position is
    /// invalid.
    pub fn write_to_position(&self, file: impl AsFd, position: u64) -> io::Result<ByteSize> {
        self.wait_for_content().map_err(io::Error::other)?;
        let vectors = self.vectors();
        let count = libc::c_int::try_from(vectors.len()).unwrap_or(libc::c_int::MAX);
        let file = file.as_fd().as_raw_fd();
        // SAFETY: as in `write_to`.
        let result =
            unsafe { libc::pwritev(file, vectors.as_ptr(), count, file_offset(position)?) };
        transferred(result)
    }
}

/// Returns a position as the argument of a system call.
fn file_offset(position: u64) -> io::Result<libc::off_t> {
    libc::off_t::try_from(position).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))
}

/// Converts the result of a system call to the number of transferred bytes or an error.
fn transferred(result: libc::ssize_t) -> io::Result<ByteSize> {
    // The value is negative only for an error.
    usize::try_from(result)
        .map(ByteSize::from_usize)
        .map_err(|_| io::Error::last_os_error())
}

#[cfg(target_os = "linux")]
#[cfg(test)]
mod tests;
