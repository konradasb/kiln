//! Decompression of gzip data.
//!
//! The data can consist of several members, each with its own header and checksum. `pigz` and the
//! eStargz format, which compresses each file separately, produce such data.

use std::io::{self, BufRead, Read};

use crc32fast::Hasher;
use kiln_units::ByteSize;
use zlib_rs::{Inflate, InflateFlush, Status};

use super::{CompressionError, GZIP_MAGIC};

/// The number of the compression method "deflate", the only one.
const DEFLATE: u8 = 8;

/// Flag of a header: a checksum of the header follows.
const HAS_CHECKSUM: u8 = 1 << 1;

/// Flag of a header: additional fields follow.
const HAS_FIELDS: u8 = 1 << 2;

/// Flag of a header: the name of the original file follows.
const HAS_NAME: u8 = 1 << 3;

/// Flag of a header: a comment follows.
const HAS_COMMENT: u8 = 1 << 4;

/// The flags of a header that have no meaning yet.
const RESERVED_FLAGS: u8 = 0xe0;

/// The maximum distance between equal data and its first occurrence, as a power of two. The format
/// limits it to 32 KiB.
const WINDOW_BITS: u8 = 15;

/// The next part of the data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Position {
    /// The header of a member, or the end.
    Header,
    /// The compressed data of a member.
    Data,
}

/// A reader that decompresses gzip data.
pub(crate) struct GzipReader<R> {
    /// The compressed data.
    source: R,
    /// The state of the decompression, which includes the last 32 KiB of the decompressed data.
    decompressor: Inflate,
    /// The next part of the data.
    position: Position,
    /// The checksum of the decompressed data in this member.
    checksum: Hasher,
}

impl<R: BufRead> GzipReader<R> {
    /// Returns a reader for data that starts with a header.
    pub(crate) fn new(source: R) -> Self {
        Self {
            source,
            decompressor: Inflate::new(false, WINDOW_BITS),
            position: Position::Header,
            checksum: Hasher::new(),
        }
    }

    /// Returns the source.
    pub(crate) fn into_source(self) -> R {
        self.source
    }

    /// Reads bytes of a header or of the end of a member.
    fn read_array<const LENGTH: usize>(&mut self) -> io::Result<[u8; LENGTH]> {
        let mut bytes = [0; LENGTH];
        self.source.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    /// Reads the header of a member.
    fn read_header(&mut self) -> io::Result<()> {
        let [magic_1, magic_2, method, flags, ..] = self.read_array::<10>()?;
        if [magic_1, magic_2] != GZIP_MAGIC || method != DEFLATE || flags & RESERVED_FLAGS != 0 {
            return Err(CompressionError::GzipHeader.into());
        }
        if flags & HAS_FIELDS != 0 {
            let length = u16::from_le_bytes(self.read_array()?);
            let mut fields = (&mut self.source).take(length.into());
            if io::copy(&mut fields, &mut io::sink())? != u64::from(length) {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        for flag in [HAS_NAME, HAS_COMMENT] {
            if flags & flag != 0 {
                self.source.skip_until(0)?;
            }
        }
        if flags & HAS_CHECKSUM != 0 {
            self.read_array::<2>()?;
        }
        Ok(())
    }

    /// Checks the end of a member.
    fn check_end(&mut self) -> io::Result<()> {
        let checksum = u32::from_le_bytes(self.read_array()?);
        let size = u32::from_le_bytes(self.read_array()?);
        let computed = std::mem::take(&mut self.checksum).finalize();
        // The member contains its size modulo 2³².
        let computed_size = self.decompressor.total_out() & u64::from(u32::MAX);
        if checksum != computed || u64::from(size) != computed_size {
            return Err(CompressionError::GzipChecksum.into());
        }
        Ok(())
    }

    /// Decompresses a part of the current member to `bytes`, which must not be empty. Returns the
    /// number of bytes, and whether the member is complete.
    fn decompress(&mut self, bytes: &mut [u8]) -> io::Result<(usize, bool)> {
        let input = self.source.fill_buf()?;
        if input.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let consumed_before = self.decompressor.total_in();
        let count_before = self.decompressor.total_out();
        let status = self
            .decompressor
            .decompress(input, bytes, InflateFlush::NoFlush);
        let is_complete = match status {
            Ok(Status::StreamEnd) => true,
            Ok(Status::Ok) => false,
            // There was input and space for output, but no progress. Another attempt would not make
            // any either.
            Ok(Status::BufError) | Err(_) => return Err(CompressionError::GzipData.into()),
        };
        let consumed = self.decompressor.total_in().saturating_sub(consumed_before);
        self.source
            .consume(ByteSize::from_bytes(consumed).as_usize());
        let count = self.decompressor.total_out().saturating_sub(count_before);
        let count = ByteSize::from_bytes(count).as_usize();
        self.checksum.update(bytes.get(..count).unwrap_or_default());
        Ok((count, is_complete))
    }
}

impl<R: BufRead> Read for GzipReader<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        loop {
            if self.position == Position::Header {
                if self.source.fill_buf()?.is_empty() {
                    return Ok(0);
                }
                self.read_header()?;
                // Repeated data never refers to another member.
                self.decompressor.reset(false);
                self.position = Position::Data;
            }
            let (count, is_complete) = self.decompress(bytes)?;
            if is_complete {
                self.check_end()?;
                self.position = Position::Header;
            }
            if count > 0 {
                return Ok(count);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::BufReader;

    use miniz_oxide::deflate::compress_to_vec;
    use proptest::prelude::*;

    use super::*;

    /// Returns a gzip member without optional fields.
    fn member(content: &[u8], level: u8) -> Vec<u8> {
        let mut member = vec![0x1f, 0x8b, DEFLATE, 0, 0, 0, 0, 0, 0, 3];
        member.extend(compress_to_vec(content, level));
        member.extend(crc32fast::hash(content).to_le_bytes());
        member.extend(u32::try_from(content.len()).unwrap().to_le_bytes());
        member
    }

    /// Reads everything, with at most `size` bytes in each step.
    fn read_in_steps(mut reader: impl Read, size: usize) -> io::Result<Vec<u8>> {
        let mut content = Vec::new();
        let mut step = vec![0; size];
        loop {
            match reader.read(&mut step)? {
                0 => return Ok(content),
                count => content.extend_from_slice(&step[..count]),
            }
        }
    }

    proptest! {
        /// The end of a piece can be at any position: in a header, in a code of the compressed
        /// data, or in a checksum.
        #[test]
        fn the_size_of_the_pieces_does_not_matter(
            parts in prop::collection::vec(
                (prop::collection::vec(0_u8..6, 0..3000), 0_u8..=10),
                1..4,
            ),
            input_size in 1_usize..50,
            output_size in 1_usize..5000,
            missing in 1_usize..20,
        ) {
            let content: Vec<_> = parts.iter().flat_map(|(part, _)| part.clone()).collect();
            let members = parts.iter().map(|(part, level)| member(part, *level));
            let compressed = members.collect::<Vec<_>>().concat();
            let read = |compressed: &[u8]| {
                let source = BufReader::with_capacity(input_size, compressed);
                read_in_steps(GzipReader::new(source), output_size)
            };
            prop_assert_eq!(read(&compressed).unwrap(), content);
            // Every member has more than 17 bytes, so the end of the last one is missing.
            let truncated = &compressed[..compressed.len() - missing.min(17)];
            prop_assert!(read(truncated).is_err());
        }
    }
}
