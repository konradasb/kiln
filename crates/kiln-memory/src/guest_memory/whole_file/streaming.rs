//! Content of the whole-memory file without a file, for programs that send or receive it.

use std::ops::{ControlFlow, Range};

use kiln_units::{ByteSize, GuestAddress};

use super::PIECE;
use crate::{GuestMemory, MemoryError};

impl GuestMemory {
    /// Passes the memory at these positions of the file to `write`, in pieces of up to 1 MiB with
    /// their positions. `goes_on` is called before each piece with its size, and stops the
    /// operation by returning `false`.
    ///
    /// The memory must not change during this operation. Otherwise the result is inconsistent.
    ///
    /// # Errors
    ///
    /// Fails if `write` fails.
    pub fn read_parts_of_whole_file<E: From<MemoryError>>(
        &self,
        parts: impl IntoIterator<Item = Range<u64>>,
        mut goes_on: impl FnMut(u64) -> bool,
        mut write: impl FnMut(u64, &[u8]) -> Result<(), E>,
    ) -> Result<ControlFlow<()>, E> {
        let mut buffer = vec![0; PIECE];
        for part in parts
            .into_iter()
            .flat_map(|positions| self.parts_in_regions(positions))
        {
            for piece in part.pieces() {
                let data = &mut buffer[..piece.len()];
                if !goes_on(u64::try_from(data.len()).unwrap_or(u64::MAX)) {
                    return Ok(ControlFlow::Break(()));
                }
                let position = part.position_of(piece.start);
                let read = part.region.mapping.read(piece.start, data);
                read.ok_or_else(|| out_of_bounds(position, data))?;
                write(position, data)?;
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    /// Writes data to the memory at this position of the file.
    ///
    /// # Errors
    ///
    /// Fails if the data extends beyond the end of the file. The data may be partially written
    /// then.
    pub fn write_to_part_of_whole_file(
        &self,
        position: u64,
        mut data: &[u8],
    ) -> Result<(), MemoryError> {
        let end = position.saturating_add(u64::try_from(data.len()).unwrap_or(u64::MAX));
        for part in self.parts_in_regions(position..end) {
            let written = data.split_at_checked(part.offsets.len());
            let (piece, rest) = written.ok_or_else(|| out_of_bounds(position, data))?;
            let region = part.region;
            let written = region.mapping.write(part.offsets.start, piece);
            written.ok_or_else(|| out_of_bounds(position, piece))?;
            region.mark_written(part.offsets.start, ByteSize::from_usize(piece.len()));
            data = rest;
        }
        if data.is_empty() {
            Ok(())
        } else {
            Err(out_of_bounds(end, data))
        }
    }

    /// Fills the memory at these positions of the file with zeros.
    ///
    /// # Errors
    ///
    /// Fails if the range extends beyond the end of the file. The range may be partially filled
    /// then.
    pub fn clear_part_of_whole_file(&self, position: u64, bytes: u64) -> Result<(), MemoryError> {
        const ZEROS: [u8; 4096] = [0; 4096];
        let end = position.checked_add(bytes);
        let end = end.ok_or_else(|| out_of_bounds(position, &[]))?;
        let mut position = position;
        while position < end {
            let left = usize::try_from(end.saturating_sub(position)).unwrap_or(usize::MAX);
            let zeros = ZEROS.get(..left).unwrap_or(&ZEROS);
            self.write_to_part_of_whole_file(position, zeros)?;
            position = position.saturating_add(ByteSize::from_usize(zeros.len()).as_u64());
        }
        Ok(())
    }
}

/// Returns the error for data beyond the end of the file.
fn out_of_bounds(position: u64, data: &[u8]) -> MemoryError {
    MemoryError::OutOfBounds {
        address: GuestAddress::new(position),
        size: ByteSize::from_usize(data.len()),
    }
}
