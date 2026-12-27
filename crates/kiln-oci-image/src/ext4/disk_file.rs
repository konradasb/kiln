//! The file that a disk is written to, and the order of the writes.

use std::fs::File;
use std::io::{self, Read};
use std::ops::Range;
use std::os::unix::fs::FileExt;

use kiln_units::ByteSize;

use super::VolumeError;

/// The capacity of the buffer for adjacent writes, in bytes.
const BUFFER_SIZE: usize = 1 << 20;

/// The unit in which zeros are detected, in bytes. This is the size of a block in most file systems of
/// hosts. Larger units need up to 8% more storage for an image, and are not faster.
const ZEROS_UNIT: usize = 4 << 10;

/// The size of the writes that replace content with zeros, in bytes.
const CLEAR_SIZE: usize = 64 << 10;

/// The destination of a disk. All its bytes are zero at first.
pub trait DiskFile {
    /// Writes bytes at a position.
    ///
    /// # Errors
    ///
    /// Fails if the storage fails or is full.
    fn write_all_at(&self, bytes: &[u8], position: u64) -> io::Result<()>;

    /// Sets a range to zero. If possible, it then occupies no storage.
    ///
    /// # Errors
    ///
    /// Fails if the storage fails or is full.
    fn clear(&self, range: Range<u64>) -> io::Result<()>;

    /// Sets the size.
    ///
    /// # Errors
    ///
    /// Fails if the storage does not support the size.
    fn set_size(&self, size: ByteSize) -> io::Result<()>;
}

impl DiskFile for File {
    fn write_all_at(&self, bytes: &[u8], position: u64) -> io::Result<()> {
        FileExt::write_all_at(self, bytes, position)
    }

    fn clear(&self, range: Range<u64>) -> io::Result<()> {
        if range.is_empty() || has_hole(self, &range) {
            return Ok(());
        }
        let zeros = vec![0; CLEAR_SIZE];
        let mut position = range.start;
        while position < range.end {
            let rest = ByteSize::from_bytes(range.end.saturating_sub(position)).as_usize();
            let piece = zeros.get(..rest).unwrap_or(&zeros);
            FileExt::write_all_at(self, piece, position)?;
            position = position.saturating_add(ByteSize::from_usize(piece.len()).as_u64());
        }
        Ok(())
    }

    fn set_size(&self, size: ByteSize) -> io::Result<()> {
        self.set_len(size.as_u64())
    }
}

/// Removes the storage of a range. Returns false if the file system does not support this.
#[cfg(target_os = "linux")]
fn has_hole(file: &File, range: &Range<u64>) -> bool {
    use rustix::fs::{FallocateFlags, fallocate};
    let flags = FallocateFlags::PUNCH_HOLE | FallocateFlags::KEEP_SIZE;
    let length = range.end.saturating_sub(range.start);
    fallocate(file, flags, range.start, length).is_ok()
}

/// Returns false, because only Linux has a system call for this.
#[cfg(not(target_os = "linux"))]
fn has_hole(_: &File, _: &Range<u64>) -> bool {
    false
}

/// A writer that combines adjacent writes, and leaves out zeros where the disk has none yet.
#[derive(Debug)]
pub(super) struct BufferedWriter {
    /// The bytes that were not written yet, followed by unused memory.
    buffer: Vec<u8>,
    /// The number of bytes that were not written yet.
    length: usize,
    /// The position of the buffer on the disk.
    start: u64,
    /// The end of the part of the disk that may contain something other than zeros.
    written_end: u64,
}

impl BufferedWriter {
    /// Returns a writer for an empty disk.
    pub(super) fn new() -> Self {
        Self {
            buffer: vec![0; BUFFER_SIZE],
            length: 0,
            start: 0,
            written_end: 0,
        }
    }

    /// Writes bytes at a position.
    pub(super) fn write(
        &mut self,
        disk: &impl DiskFile,
        position: u64,
        mut bytes: &[u8],
    ) -> Result<(), VolumeError> {
        let length = ByteSize::from_usize(bytes.len()).as_u64();
        self.write_from(disk, position, length, &mut bytes)
    }

    /// Writes zeros at a position.
    pub(super) fn write_zeros(
        &mut self,
        disk: &impl DiskFile,
        position: u64,
        count: u64,
    ) -> Result<(), VolumeError> {
        self.write_from(disk, position, count, &mut io::repeat(0))
    }

    /// Writes `count` bytes from a source at a position.
    pub(super) fn write_from(
        &mut self,
        disk: &impl DiskFile,
        position: u64,
        count: u64,
        source: &mut impl Read,
    ) -> Result<(), VolumeError> {
        if position != self.end() {
            self.flush(disk)?;
            self.start = position;
        }
        let mut rest = ByteSize::from_bytes(count).as_usize();
        while rest > 0 {
            if self.length == self.buffer.len() {
                self.flush(disk)?;
            }
            let free = self.buffer.get_mut(self.length..).unwrap_or_default();
            let size = free.len().min(rest);
            let read = source.read_exact(free.get_mut(..size).unwrap_or_default());
            read.map_err(VolumeError::Source)?;
            self.length = self.length.saturating_add(size);
            rest = rest.saturating_sub(size);
        }
        Ok(())
    }

    /// Returns the position after the buffered bytes.
    fn end(&self) -> u64 {
        self.position_of(self.length)
    }

    /// Returns the position of a byte in the buffer.
    fn position_of(&self, index: usize) -> u64 {
        let index = ByteSize::from_usize(index).as_u64();
        self.start.saturating_add(index)
    }

    /// Writes the buffered bytes to the disk.
    pub(super) fn flush(&mut self, disk: &impl DiskFile) -> Result<(), VolumeError> {
        let mut pending = 0..0;
        for start in (0..self.length).step_by(ZEROS_UNIT) {
            let end = start.saturating_add(ZEROS_UNIT).min(self.length);
            let piece = self.buffer.get(start..end).unwrap_or_default();
            if self.position_of(start) >= self.written_end && is_zero(piece) {
                self.write_part(disk, pending)?;
                pending = end..end;
            } else {
                pending.end = end;
            }
        }
        self.write_part(disk, pending)?;
        self.start = self.end();
        self.written_end = self.written_end.max(self.start);
        self.length = 0;
        Ok(())
    }

    /// Writes a part of the buffer to the disk.
    fn write_part(&self, disk: &impl DiskFile, part: Range<usize>) -> Result<(), VolumeError> {
        let position = self.position_of(part.start);
        match self.buffer.get(part) {
            None | Some([]) => Ok(()),
            Some(bytes) => disk
                .write_all_at(bytes, position)
                .map_err(VolumeError::Disk),
        }
    }
}

/// Returns whether all bytes are zero.
fn is_zero(bytes: &[u8]) -> bool {
    // Most data differs in the first bytes, and the compiler vectorises the check of a chunk.
    bytes
        .chunks(256)
        .all(|chunk| chunk.iter().fold(0, |all, byte| all | byte) == 0)
}
