//! Writes of the memory to a file, for snapshots.

use std::fs::File;
use std::io;
use std::ops::{ControlFlow, Range};

use kiln_units::ByteSize;

use super::{PageRun, RegionPart};
use crate::MemoryError;
use crate::guest_memory::{GuestMemory, Region};

/// The place of the whole memory in a file.
#[derive(Clone, Copy, Debug)]
pub struct FilePlace<'file> {
    /// The file.
    pub file: &'file File,
    /// The position of the first byte of the memory.
    pub start: u64,
}

impl<'file> From<&'file File> for FilePlace<'file> {
    /// Returns the start of the file.
    fn from(file: &'file File) -> Self {
        Self { file, start: 0 }
    }
}

impl GuestMemory {
    /// Writes the whole memory to an empty file, whose size becomes that of the memory. `goes_on`
    /// is called before each piece with the size of the piece, and stops the operation by returning
    /// `false`. The host starts to write large amounts of data to the disk concurrently, but only a
    /// sync writes all of it and makes the file durable.
    ///
    /// The memory must not change during this operation. Otherwise the file is inconsistent.
    ///
    /// # Errors
    ///
    /// Fails if the data cannot be written.
    pub fn write_to_file(
        &self,
        file: &File,
        goes_on: impl FnMut(u64) -> bool,
    ) -> Result<ControlFlow<()>, MemoryError> {
        self.write_parts_to_file(file, self.parts_with_content(), goes_on)
    }

    /// Like [`Self::write_to_file`], but writes only the parts of the memory at these positions,
    /// which count from the start of the memory. All other parts become holes, regardless of the
    /// content of the memory.
    ///
    /// The data stays in the page cache until the caller syncs the file. An earlier write-back is
    /// slower on SSDs, see decision 0181.
    ///
    /// # Errors
    ///
    /// Fails if the data cannot be written.
    pub fn write_parts_to_file<'file>(
        &self,
        place: impl Into<FilePlace<'file>>,
        parts: impl IntoIterator<Item = Range<u64>>,
        goes_on: impl FnMut(u64) -> bool,
    ) -> Result<ControlFlow<()>, MemoryError> {
        let FilePlace { file, start } = place.into();
        let written = self.for_each_piece(parts, goes_on, |part, piece| {
            let position = part.region_position.saturating_add(start);
            part.region.write_piece(piece, file, position)
        })?;
        if written.is_break() {
            return Ok(ControlFlow::Break(()));
        }
        // The file may end with a hole.
        let size = self.whole_file_size();
        file.set_len(start.saturating_add(size))
            .map_err(|source| not_written(ByteSize::from_bytes(size), source))?;
        Ok(ControlFlow::Continue(()))
    }

    /// Overwrites parts of a file that has an old content of the memory. Zeros are written too.
    ///
    /// # Errors
    ///
    /// Fails if the data cannot be written.
    pub fn overwrite_parts_of_file<'file>(
        &self,
        place: impl Into<FilePlace<'file>>,
        parts: impl IntoIterator<Item = Range<u64>>,
        goes_on: impl FnMut(u64) -> bool,
    ) -> Result<ControlFlow<()>, MemoryError> {
        let FilePlace { file, start } = place.into();
        self.for_each_piece(parts, goes_on, |part, piece| {
            let position = part.region_position.saturating_add(start);
            part.region.write_bytes(piece, file, position)
        })
    }

    /// Calls `write` for each piece of these parts, with its region and its offsets there.
    /// `goes_on` is called before each piece, with its size.
    fn for_each_piece(
        &self,
        parts: impl IntoIterator<Item = Range<u64>>,
        mut goes_on: impl FnMut(u64) -> bool,
        mut write: impl FnMut(&RegionPart<'_>, Range<usize>) -> io::Result<()>,
    ) -> Result<ControlFlow<()>, MemoryError> {
        for positions in parts {
            for part in self.parts_in_regions(positions) {
                for piece in part.pieces() {
                    if !goes_on(u64::try_from(piece.len()).unwrap_or(u64::MAX)) {
                        return Ok(ControlFlow::Break(()));
                    }
                    write(&part, piece)
                        .map_err(|source| not_written(part.region.range.size, source))?;
                }
            }
        }
        Ok(ControlFlow::Continue(()))
    }
}

impl Region {
    /// Writes the non-zero pages of a piece. `position` is that of the region in the file.
    fn write_piece(&self, piece: Range<usize>, file: &File, position: u64) -> io::Result<()> {
        self.page_runs(piece).try_for_each(|run| match run {
            PageRun::Content(bytes) => self.write_bytes(bytes, file, position),
            PageRun::Zeros(_) => Ok(()),
        })
    }

    /// Writes a range of the region.
    fn write_bytes(&self, bytes: Range<usize>, file: &File, position: u64) -> io::Result<()> {
        let position = u64::try_from(bytes.start)
            .ok()
            .and_then(|start| position.checked_add(start))
            .ok_or(io::ErrorKind::InvalidInput)?;
        self.mapping
            .write_to_file(bytes.start, bytes.len(), file, position)
            .ok_or(io::ErrorKind::InvalidInput)?
    }
}

/// Returns the error for a region that cannot be written to a file.
fn not_written(size: ByteSize, source: io::Error) -> MemoryError {
    MemoryError::Host {
        action: "write to a file",
        size,
        source,
    }
}
