//! gzip, as in RFC 1952: a header, a stream in the format DEFLATE, and a checksum.

use std::io::{BufRead, Read};

use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::inflate_flags::TINFL_FLAG_HAS_MORE_INPUT;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress};

use crate::DecodeError;
use crate::error::Corrupt;
use crate::output::{Extent, Output, expect_no_other_file};

/// The size of the output buffer, which is also the history. It must be a power of two, and at
/// least 32 KiB, the maximum distance of a reference.
const BUFFER: usize = 128 << 10;

/// The start of each file: the magic number, and the only defined compression method.
const MAGIC: [u8; 3] = [0x1f, 0x8b, 8];

/// The flag for a checksum of the header.
const HAS_HEADER_CHECKSUM: u8 = 1 << 1;

/// The flag for an extra field.
const HAS_EXTRA_FIELD: u8 = 1 << 2;

/// The flag for a file name.
const HAS_NAME: u8 = 1 << 3;

/// The flag for a comment.
const HAS_COMMENT: u8 = 1 << 4;

/// Decodes a file. Other data than a second file is ignored after its end.
pub(crate) fn decode(
    source: &mut impl BufRead,
    output: &mut Output<'_>,
    extent: Extent,
) -> Result<(), DecodeError> {
    skip_header(source)?;
    let mut decompressor = Box::<DecompressorOxide>::default();
    let mut buffer = vec![0; BUFFER];
    let mut start = 0;
    let mut checksum = crc32fast::Hasher::new();
    loop {
        let input = source.fill_buf()?;
        if input.is_empty() {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
        }
        let (status, read, written) = decompress(
            &mut decompressor,
            input,
            &mut buffer,
            start,
            TINFL_FLAG_HAS_MORE_INPUT,
        );
        source.consume(read);
        let end = start.saturating_add(written);
        let decoded = buffer.get(start..end).ok_or(Corrupt)?;
        checksum.update(decoded);
        output.append(decoded)?;
        if output.has(extent) {
            return Ok(());
        }
        match status {
            TINFLStatus::Done => break,
            TINFLStatus::NeedsMoreInput | TINFLStatus::HasMoreOutput if read > 0 || written > 0 => {
                // The decompressor continues at the start of a full buffer.
                start = if end == BUFFER { 0 } else { end };
            }
            _ => return Err(Corrupt.into()),
        }
    }
    let mut expected = [0; 4];
    source.read_exact(&mut expected)?;
    if u32::from_le_bytes(expected) != checksum.finalize() {
        return Err(DecodeError::Invalid {
            problem: "the checksum of its compressed data is wrong",
        });
    }
    // The size of the output, which the checksum makes redundant.
    skip(source, 4)?;
    expect_no_other_file(source, &MAGIC)
}

/// Skips the header of a file.
fn skip_header(source: &mut impl BufRead) -> Result<(), DecodeError> {
    // The magic number, the flags, the time, and two fields about the origin.
    let mut header = [0; 10];
    source.read_exact(&mut header)?;
    let flags = header[3];
    let known = HAS_HEADER_CHECKSUM | HAS_EXTRA_FIELD | HAS_NAME | HAS_COMMENT | 1;
    if !header.starts_with(&MAGIC) || flags & !known != 0 {
        return Err(Corrupt.into());
    }
    if flags & HAS_EXTRA_FIELD != 0 {
        let mut size = [0; 2];
        source.read_exact(&mut size)?;
        skip(source, u16::from_le_bytes(size).into())?;
    }
    for text in [HAS_NAME, HAS_COMMENT] {
        if flags & text != 0 {
            source.skip_until(0)?;
        }
    }
    if flags & HAS_HEADER_CHECKSUM != 0 {
        skip(source, 2)?;
    }
    Ok(())
}

/// Skips bytes. A missing part causes an error at the next read.
fn skip(source: &mut impl Read, count: u64) -> Result<(), DecodeError> {
    std::io::copy(&mut source.take(count), &mut std::io::sink())?;
    Ok(())
}
