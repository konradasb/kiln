//! Decompression of gzip data.
//!
//! The data can consist of several members, each with its own header and checksum. `pigz` and the
//! eStargz format, which compresses each file separately, produce such data.

use std::io::{self, BufRead, Read};
use std::ops::Range;

use crc32fast::Hasher;
use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::inflate_flags::{
    TINFL_FLAG_HAS_MORE_INPUT, TINFL_FLAG_IGNORE_ADLER32, TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
};
use miniz_oxide::inflate::core::{DecompressorOxide, decompress};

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

/// The maximum distance between equal data and its first occurrence, in bytes.
const HISTORY_SIZE: usize = 32 << 10;

/// The size of the window: the history and new data, in bytes.
const WINDOW_SIZE: usize = HISTORY_SIZE + (256 << 10);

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
    /// The state of the decompression.
    decompressor: Box<DecompressorOxide>,
    /// The last decompressed data. The decompressor copies repeated data from it. A window that does
    /// not wrap around at its end makes these copies faster.
    window: Vec<u8>,
    /// The part of the window that the caller has not read.
    unread: Range<usize>,
    /// The next part of the data.
    position: Position,
    /// The checksum of the decompressed data in this member.
    checksum: Hasher,
    /// The size of the decompressed data in this member, modulo 2³².
    size: u32,
}

impl<R: BufRead> GzipReader<R> {
    /// Returns a reader for data that starts with a header.
    pub(crate) fn new(source: R) -> Self {
        Self {
            source,
            decompressor: Box::default(),
            window: vec![0; WINDOW_SIZE],
            unread: 0..0,
            position: Position::Header,
            checksum: Hasher::new(),
            size: 0,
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
        if checksum != computed || size != self.size {
            return Err(CompressionError::GzipChecksum.into());
        }
        self.size = 0;
        Ok(())
    }

    /// Decompresses a part of the current member, after the caller has read the window. Returns
    /// whether the member is complete.
    fn decompress(&mut self) -> io::Result<bool> {
        if self.unread.end == self.window.len() {
            let history = self.window.len().saturating_sub(HISTORY_SIZE);
            self.window.copy_within(history.., 0);
            self.unread = HISTORY_SIZE..HISTORY_SIZE;
        }
        let input = self.source.fill_buf()?;
        if input.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let flags = TINFL_FLAG_HAS_MORE_INPUT
            | TINFL_FLAG_IGNORE_ADLER32
            | TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
        let start = self.unread.end;
        let (status, consumed, count) = decompress(
            &mut self.decompressor,
            input,
            &mut self.window,
            start,
            flags,
        );
        self.source.consume(consumed);
        let is_complete = match status {
            TINFLStatus::Done => true,
            TINFLStatus::NeedsMoreInput | TINFLStatus::HasMoreOutput => false,
            _ => return Err(CompressionError::GzipData.into()),
        };
        self.unread = start..start.saturating_add(count);
        let output = self.window.get(self.unread.clone()).unwrap_or_default();
        self.checksum.update(output);
        // The window is smaller than 2³² bytes.
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        self.size = self.size.wrapping_add(count);
        Ok(is_complete)
    }
}

impl<R: BufRead> Read for GzipReader<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        while self.unread.is_empty() {
            if self.position == Position::Header {
                if self.source.fill_buf()?.is_empty() {
                    return Ok(0);
                }
                self.read_header()?;
                self.decompressor.init();
                // Repeated data never refers to another member.
                self.unread = 0..0;
                self.position = Position::Data;
            }
            if self.decompress()? {
                self.check_end()?;
                self.position = Position::Header;
            }
        }
        let mut unread = self.window.get(self.unread.clone()).unwrap_or_default();
        let count = unread.read(bytes)?;
        self.unread.start = self.unread.start.saturating_add(count);
        Ok(count)
    }
}
