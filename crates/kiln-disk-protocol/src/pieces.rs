//! The division of a disk into pieces.

use std::ops::{Range, RangeInclusive};

use thiserror::Error;

use crate::Part;

/// The unit of the size of a disk, in bytes.
const SECTOR_SIZE: u64 = 512;

/// The allowed sizes of a piece, in bytes.
const PIECE_SIZES: RangeInclusive<u64> = 4096..=16 << 20;

/// The maximum number of pieces. Kiln keeps a bit for each piece, and thus at most 8 MiB per disk.
const MAX_COUNT: u64 = 1 << 26;

/// The division of a disk into pieces of the same size. The last piece can be shorter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pieces {
    /// The size of the disk, in bytes. It is not zero.
    disk_size: u64,
    /// The size of a piece, in bytes. It is a power of two.
    piece_size: u64,
}

/// The sizes in `welcome` violate the protocol.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum InvalidPieces {
    /// The size of the disk is not a positive multiple of the sector size.
    #[error("the disk size {0} is not a positive multiple of 512 bytes")]
    DiskSize(u64),
    /// The size of a piece is not allowed.
    #[error("the piece size {0} is not a power of two from 4 KiB to 16 MiB")]
    PieceSize(u64),
    /// The disk has too many pieces.
    #[error("the disk has {0} pieces instead of at most 67108864")]
    Count(u64),
}

impl Pieces {
    /// Divides a disk into pieces. Both sizes are in bytes.
    ///
    /// # Errors
    ///
    /// Fails if the protocol does not allow these sizes.
    pub fn new(disk_size: u64, piece_size: u64) -> Result<Self, InvalidPieces> {
        if disk_size == 0 || !disk_size.is_multiple_of(SECTOR_SIZE) {
            return Err(InvalidPieces::DiskSize(disk_size));
        }
        if !piece_size.is_power_of_two() || !PIECE_SIZES.contains(&piece_size) {
            return Err(InvalidPieces::PieceSize(piece_size));
        }
        let pieces = Self {
            disk_size,
            piece_size,
        };
        if pieces.count() > MAX_COUNT {
            return Err(InvalidPieces::Count(pieces.count()));
        }
        Ok(pieces)
    }

    /// Returns the size of the disk, in bytes.
    #[must_use]
    pub fn disk_size(&self) -> u64 {
        self.disk_size
    }

    /// Returns the size of a piece, in bytes.
    #[must_use]
    pub fn piece_size(&self) -> u64 {
        self.piece_size
    }

    /// Returns the number of pieces.
    #[must_use]
    pub fn count(&self) -> u64 {
        self.disk_size.div_ceil(self.piece_size)
    }

    /// Returns the numbers of the pieces that contain these positions.
    #[must_use]
    pub fn around(&self, positions: &Range<u64>) -> Range<u64> {
        let end = positions.end.min(self.disk_size).div_ceil(self.piece_size);
        (positions.start / self.piece_size).min(end)..end
    }

    /// Returns the positions of these pieces.
    #[must_use]
    pub fn positions(&self, numbers: &Range<u64>) -> Range<u64> {
        let position = |number: u64| number.saturating_mul(self.piece_size).min(self.disk_size);
        position(numbers.start)..position(numbers.end)
    }

    /// Returns the range of these pieces for a message.
    #[must_use]
    pub fn part(&self, numbers: &Range<u64>) -> Part {
        let positions = self.positions(numbers);
        Part {
            position: positions.start,
            size: positions.end.saturating_sub(positions.start),
        }
    }

    /// Returns the numbers of the pieces in the range of a message. Returns `None` if the range is
    /// empty, does not consist of whole pieces, or exceeds the disk.
    #[must_use]
    pub fn numbers(&self, part: Part) -> Option<Range<u64>> {
        let end = part.position.checked_add(part.size)?;
        let numbers = self.around(&(part.position..end));
        (part.size > 0 && self.positions(&numbers) == (part.position..end)).then_some(numbers)
    }
}
