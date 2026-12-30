//! The output of the decoders.
//!
//! Compressed data refers to earlier output: the *history*. The history of a kernel that is
//! compressed with `zstd -22` can have 128 MiB. The decoders therefore read it from the
//! destination, instead of a copy in this process.

use std::io::{self, Read};

use kiln_units::ByteSize;

use crate::error::Corrupt;
use crate::{DecodeError, HEADER_SIZE};

/// The memory that receives a kernel.
pub trait Destination {
    /// Writes the next part of the kernel, which starts at `offset`. The parts are in order, and
    /// without gaps.
    ///
    /// # Errors
    ///
    /// Fails if the memory cannot be written.
    fn write(&mut self, offset: ByteSize, bytes: &[u8]) -> io::Result<()>;

    /// Reads a part of the kernel that has already been written.
    ///
    /// # Errors
    ///
    /// Fails if the memory cannot be read.
    fn read(&self, offset: ByteSize, bytes: &mut [u8]) -> io::Result<()>;
}

/// The part of a kernel that is decoded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Extent {
    /// At least the header. No checksum is verified.
    Header,
    /// The complete kernel.
    Complete,
}

/// The decoded part of a kernel.
pub(crate) struct Output<'destination> {
    /// The memory of the kernel.
    destination: &'destination mut dyn Destination,
    /// The size of the decoded part.
    size: ByteSize,
    /// The maximum size of the kernel.
    limit: ByteSize,
}

impl<'destination> Output<'destination> {
    /// Returns an empty output.
    pub(crate) fn new(destination: &'destination mut dyn Destination, limit: ByteSize) -> Self {
        Self {
            destination,
            size: ByteSize::ZERO,
            limit,
        }
    }

    /// Returns the size of the decoded part.
    pub(crate) fn size(&self) -> ByteSize {
        self.size
    }

    /// Returns whether the decoded part is sufficient.
    pub(crate) fn has(&self, extent: Extent) -> bool {
        extent == Extent::Header && self.size >= ByteSize::from_usize(HEADER_SIZE)
    }

    /// Appends bytes.
    pub(crate) fn append(&mut self, bytes: &[u8]) -> Result<(), DecodeError> {
        let limit = self.limit;
        let end = self.size.checked_add(ByteSize::from_usize(bytes.len()));
        let end = end
            .filter(|end| *end <= limit)
            .ok_or(DecodeError::TooLarge { limit })?;
        self.destination
            .write(self.size, bytes)
            .map_err(|source| DecodeError::Store { source })?;
        self.size = end;
        Ok(())
    }

    /// Copies earlier output. The copy begins `distance` before the end, and must not reach beyond
    /// the end.
    pub(crate) fn read_back(&self, distance: usize, bytes: &mut [u8]) -> Result<(), DecodeError> {
        let start = self.size.checked_sub(ByteSize::from_usize(distance));
        let start = start.ok_or(Corrupt)?;
        self.destination
            .read(start, bytes)
            .map_err(|source| DecodeError::Store { source })
    }
}

/// Checks that no other compressed file follows the decoded one. Both formats permit this, and the
/// content would be the concatenation of all files. Without the check, the kernel would lack all
/// but its first part. `magic` is the start of a file.
pub(crate) fn expect_no_other_file(
    source: &mut impl Read,
    magic: &[u8],
) -> Result<(), DecodeError> {
    let mut start = Vec::with_capacity(magic.len());
    let limit = ByteSize::from_usize(magic.len()).as_u64();
    source.take(limit).read_to_end(&mut start)?;
    if start == magic {
        return Err(DecodeError::Invalid {
            problem: "it consists of several compressed files, which is not supported",
        });
    }
    Ok(())
}

/// A vector contains the whole output, and grows with each part.
impl Destination for Vec<u8> {
    fn write(&mut self, _offset: ByteSize, bytes: &[u8]) -> io::Result<()> {
        self.extend_from_slice(bytes);
        Ok(())
    }

    fn read(&self, offset: ByteSize, bytes: &mut [u8]) -> io::Result<()> {
        let start = offset.as_usize();
        let written = start
            .checked_add(bytes.len())
            .and_then(|end| self.get(start..end))
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        bytes.copy_from_slice(written);
        Ok(())
    }
}
