//! Memory for direct I/O, and reads and writes of metadata through it.
//!
//! Kiln reads the tables of images and overlays into structures of any alignment. The functions
//! here read whole blocks into an aligned buffer instead, and copy the wanted bytes. They also work
//! for files without `O_DIRECT`.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::unix::fs::FileExt;

use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

/// The size of the unit of an [`AlignedBuffer`], which is also its alignment.
const PAGE_SIZE: usize = 4096;

/// The size of [`PAGE_SIZE`] in a file.
const PAGE_IN_FILE: u64 = 4096;

/// The maximum number of pages of the buffer for metadata.
const PAGES_AT_ONCE: usize = 256;

/// Aligned bytes.
#[derive(Clone, Copy, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C, align(4096))]
struct Page([u8; PAGE_SIZE]);

/// A buffer whose address and size suit direct I/O to every supported file.
pub struct AlignedBuffer(Vec<Page>);

impl AlignedBuffer {
    /// Returns a buffer of this number of pages of 4096 bytes, filled with zeros.
    #[must_use]
    pub fn new(page_count: usize) -> Self {
        Self(vec![Page([0; PAGE_SIZE]); page_count])
    }

    /// Returns a buffer that can hold any `size` bytes of a file with the blocks around them.
    #[must_use]
    pub fn with_room_for(size: usize) -> Self {
        Self::new(size.div_ceil(PAGE_SIZE).saturating_add(1))
    }

    /// Returns the content.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    /// Returns the content for changes.
    pub fn as_mut_bytes(&mut self) -> &mut [u8] {
        self.0.as_mut_bytes()
    }

    /// Fills the buffer from a page boundary of a file. Returns the number of bytes, which is
    /// smaller than the buffer only at the end of the file.
    #[cfg(target_os = "linux")]
    pub(crate) fn read_front(&mut self, file: &File, position: u64) -> io::Result<usize> {
        fill(self.as_mut_bytes(), position, |bytes, position| {
            file.read_at(bytes, position)
        })
    }

    /// Reads `size` bytes at `position` of a file, together with the blocks around them. Returns
    /// the bytes.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read, if it ends before, or if the buffer is too small: see
    /// [`Self::with_room_for`].
    pub fn read(&mut self, file: &File, position: u64, size: usize) -> io::Result<&[u8]> {
        self.read_with(position, size, |bytes, position| {
            file.read_at(bytes, position)
        })
    }

    /// Like [`Self::read`], with a function that reads bytes at a position.
    fn read_with(
        &mut self,
        position: u64,
        size: usize,
        read: impl FnMut(&mut [u8], u64) -> io::Result<usize>,
    ) -> io::Result<&[u8]> {
        let skipped = position % PAGE_IN_FILE;
        let start = position.saturating_sub(skipped);
        let skipped = usize::try_from(skipped).unwrap_or(PAGE_SIZE);
        let end = skipped.saturating_add(size);
        let blocks = self
            .as_mut_bytes()
            .get_mut(..end.next_multiple_of(PAGE_SIZE))
            .ok_or(ErrorKind::InvalidInput)?;
        let count = fill(blocks, start, read)?;
        if count < end {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        Ok(blocks.get(skipped..end).unwrap_or_default())
    }
}

/// Reads until the buffer is full or the file ends. Returns the number of bytes. Every read begins
/// at a page boundary, because direct I/O refuses other positions.
fn fill(
    bytes: &mut [u8],
    position: u64,
    mut read: impl FnMut(&mut [u8], u64) -> io::Result<usize>,
) -> io::Result<usize> {
    let (mut start, mut end) = (0, 0);
    while let Some(rest) = bytes.get_mut(start..).filter(|rest| !rest.is_empty()) {
        let count = match read(rest, advanced(position, start)) {
            Ok(count) => count,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let previous_end = end;
        end = start.saturating_add(count);
        if end <= previous_end {
            // A second read has not reached further, so this is the end of the file.
            break;
        }
        start = end.saturating_sub(end % PAGE_SIZE);
    }
    Ok(end)
}

/// Fills `bytes` from a position of a file, which can be open with `O_DIRECT`.
///
/// # Errors
///
/// Fails if the file cannot be read, or if it ends before.
pub fn read_exact_at(file: &File, bytes: &mut [u8], position: u64) -> io::Result<()> {
    read_exact_with(bytes, position, |bytes, position| {
        file.read_at(bytes, position)
    })
}

/// Like [`read_exact_at`], with a function that reads bytes at a position.
///
/// # Errors
///
/// Fails like `read`, or if it returns zero before `bytes` is full.
pub fn read_exact_with(
    bytes: &mut [u8],
    position: u64,
    mut read: impl FnMut(&mut [u8], u64) -> io::Result<usize>,
) -> io::Result<()> {
    let size_at_once = PAGES_AT_ONCE.saturating_mul(PAGE_SIZE);
    let mut buffer = AlignedBuffer::with_room_for(bytes.len().min(size_at_once));
    let mut position = position;
    for part in bytes.chunks_mut(size_at_once) {
        part.copy_from_slice(buffer.read_with(position, part.len(), &mut read)?);
        position = advanced(position, part.len());
    }
    Ok(())
}

/// Writes whole pages to a position of a file, which can be open with `O_DIRECT`.
///
/// # Errors
///
/// Fails if the file cannot be written, or if the position or the size is not a multiple of 4096.
pub fn write_all_at(file: &File, bytes: &[u8], position: u64) -> io::Result<()> {
    if !position.is_multiple_of(PAGE_IN_FILE) || !bytes.len().is_multiple_of(PAGE_SIZE) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let mut buffer = AlignedBuffer::new(bytes.len().div_ceil(PAGE_SIZE));
    buffer.as_mut_bytes().copy_from_slice(bytes);
    file.write_all_at(buffer.as_bytes(), position)
}

/// Returns `position` advanced by `count` bytes.
fn advanced(position: u64, count: usize) -> u64 {
    // No file has this size.
    position.saturating_add(u64::try_from(count).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests;
