//! Decoder for the compressed aarch64 kernels of Linux distributions.
//!
//! A boot loader of an aarch64 machine needs the uncompressed format `Image`. Distributions
//! compress this file and wrap it in EFI programs, because their boot loader is UEFI firmware.
//! [`find`] locates the kernel in such a file, and [`CompressedKernel::decode`] decompresses it.
//!
//! The decoders need no copy of the kernel in this process. They write it to a [`Destination`],
//! usually the guest memory, and read earlier parts of the kernel from there. [`Kernel::to_image`]
//! returns the kernel in a vector instead, for programs that write it to a file.
//!
//! The files are untrusted. The size of the output is limited by the caller, and the memory of the
//! decoders by constants.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod container;
mod error;
mod file_part;
#[cfg(any(test, feature = "files"))]
pub mod files;
mod gzip;
mod image;
mod output;
mod zstandard;

#[cfg(test)]
mod tests;

use std::io::Read;

use kiln_units::ByteSize;

pub use container::{Kernel, find};
pub use error::DecodeError;
pub use file_part::FilePart;
pub use output::Destination;

use output::{Extent, Output};

/// The size of the header of an `Image`.
pub const HEADER_SIZE: usize = 64;

/// The maximum amount of compressed data before the end of the first block, which contains the
/// header of the kernel. A block of Zstandard has at most 128 KiB.
const FIRST_BLOCK_LIMIT: u64 = 256 << 10;

/// The maximum excess of the compressed size over the size of the kernel. Data that cannot be
/// compressed becomes slightly larger.
const COMPRESSION_OVERHEAD: ByteSize = ByteSize::from_kib(64);

/// The compression formats that the decoder supports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Compression {
    /// gzip, as in RFC 1952.
    Gzip,
    /// Zstandard, as in RFC 8878.
    Zstandard,
}

/// A compressed kernel in a file.
#[derive(Clone, Copy, Debug)]
pub struct CompressedKernel<'file> {
    /// The compressed data.
    data: FilePart<'file>,
    /// The format of the data.
    compression: Compression,
}

impl CompressedKernel<'_> {
    /// Decodes the header of the kernel, and at most 256 KiB of the file.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read, or if its data is invalid.
    pub fn header(&self) -> Result<[u8; HEADER_SIZE], DecodeError> {
        let mut beginning = Vec::new();
        let mut output = Output::new(&mut beginning, ByteSize::from_bytes(u64::MAX));
        self.decode_from(FIRST_BLOCK_LIMIT, &mut output, Extent::Header)?;
        beginning
            .first_chunk()
            .copied()
            .ok_or(DecodeError::Invalid {
                problem: "its decompressed data is shorter than the header of a kernel",
            })
    }

    /// Decodes the complete kernel, and returns its size. Fails if the kernel is larger than
    /// `limit`.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read, if its data is invalid, or if `destination` fails. Parts
    /// of the kernel may already have been written.
    pub fn decode(
        &self,
        destination: &mut dyn Destination,
        limit: ByteSize,
    ) -> Result<ByteSize, DecodeError> {
        // Blocks without content would otherwise need time that depends only on the file.
        let input_limit = limit.checked_add(COMPRESSION_OVERHEAD);
        if input_limit.is_some_and(|input_limit| self.data.size() > input_limit) {
            return Err(DecodeError::TooLarge { limit });
        }
        let mut output = Output::new(destination, limit);
        self.decode_from(u64::MAX, &mut output, Extent::Complete)?;
        Ok(output.size())
    }

    /// Decodes the kernel from at most `input_limit` bytes of compressed data.
    fn decode_from(
        &self,
        input_limit: u64,
        output: &mut Output<'_>,
        extent: Extent,
    ) -> Result<(), DecodeError> {
        let mut source = self.data.reader().take(input_limit);
        match self.compression {
            Compression::Gzip => gzip::decode(&mut source, output, extent),
            Compression::Zstandard => zstandard::decode(&mut source, output, extent),
        }
    }
}
