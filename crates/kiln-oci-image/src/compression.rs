//! Decompression of layers.
//!
//! The first bytes of a layer determine its format, and not the media type in the manifest, because
//! some tools write a wrong one. Docker does the same.

mod gzip;
mod zstandard;

use std::io::{self, BufRead, Read, Write};
use std::thread;

use kiln_units::ByteSize;
use thiserror::Error;

use gzip::GzipReader;
use zstandard::ZstandardReader;

use crate::error::ImageError;
use crate::layer::LimitedReader;
use crate::read_ahead::ReadAhead;

/// The size of the pieces that [`decompress`] writes, in bytes.
const PIECE_SIZE: usize = 256 << 10;

/// The first bytes of data that is compressed with gzip.
const GZIP_MAGIC: &[u8] = &[0x1f, 0x8b];

/// The compressed data is invalid.
#[derive(Debug, Error)]
pub enum CompressionError {
    /// The header of the gzip data is invalid.
    #[error("invalid gzip header")]
    GzipHeader,
    /// The gzip data cannot be decompressed.
    #[error("invalid gzip data")]
    GzipData,
    /// The decompressed data does not have the checksum or the size that the gzip data specifies.
    #[error("wrong checksum of the gzip data")]
    GzipChecksum,
    /// The zstd data cannot be decompressed.
    #[error("invalid zstd data: {0}")]
    Zstandard(String),
}

impl From<CompressionError> for io::Error {
    fn from(error: CompressionError) -> Self {
        Self::new(io::ErrorKind::InvalidData, error)
    }
}

/// Decompresses an archive with images, or copies it if it is not compressed. [`ImageArchive`]
/// needs a file that supports reads at any position.
///
/// [`ImageArchive`]: crate::ImageArchive
///
/// # Errors
///
/// Fails if the compressed data is invalid or has more than `max_size` bytes without compression,
/// or if the source or the destination fails.
pub fn decompress(
    source: impl Read + Send,
    destination: &mut impl Write,
    max_size: ByteSize,
) -> Result<(), ImageError> {
    let unreadable = |source| ImageError::Read {
        part: "the archive".to_owned(),
        source,
    };
    thread::scope(|scope| {
        let source = ReadAhead::start(scope, "archive", source).map_err(unreadable)?;
        let decompressor = Decompressor::new(source).map_err(unreadable)?;
        let mut content = LimitedReader::new(decompressor, max_size);
        let mut piece = vec![0; PIECE_SIZE];
        loop {
            let count = content.read(&mut piece).map_err(unreadable)?;
            let bytes = piece.get(..count).unwrap_or_default();
            if bytes.is_empty() {
                return Ok(());
            }
            let written = destination.write_all(bytes);
            written.map_err(ImageError::TemporaryFile)?;
        }
    })
}

/// Returns whether content with this start is compressed.
pub(crate) fn is_compressed(start: &[u8]) -> bool {
    start.starts_with(GZIP_MAGIC) || zstandard::is_frame(start)
}

/// A reader that decompresses a layer.
pub(crate) enum Decompressor<R> {
    /// The layer is not compressed.
    None(R),
    /// The layer is compressed with gzip.
    Gzip(GzipReader<R>),
    /// The layer is compressed with zstd.
    Zstandard(Box<ZstandardReader<R>>),
}

impl<R: BufRead> Decompressor<R> {
    /// Detects the format of the content.
    ///
    /// # Errors
    ///
    /// Fails if the source fails.
    pub(crate) fn new(mut source: R) -> io::Result<Self> {
        let start = source.fill_buf()?;
        Ok(if start.starts_with(GZIP_MAGIC) {
            Self::Gzip(GzipReader::new(source))
        } else if zstandard::is_frame(start) {
            Self::Zstandard(Box::new(ZstandardReader::new(source)))
        } else {
            Self::None(source)
        })
    }

    /// Returns the source.
    pub(crate) fn into_source(self) -> R {
        match self {
            Self::None(source) => source,
            Self::Gzip(reader) => reader.into_source(),
            Self::Zstandard(reader) => reader.into_source(),
        }
    }
}

impl<R: BufRead> Read for Decompressor<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::None(source) => source.read(bytes),
            Self::Gzip(reader) => reader.read(bytes),
            Self::Zstandard(reader) => reader.read(bytes),
        }
    }
}
