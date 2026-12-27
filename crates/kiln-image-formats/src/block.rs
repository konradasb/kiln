//! Parts of a disk that a reader has to decode, such as compressed clusters.

use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
use thiserror::Error;

use crate::image_map::SECTOR_SIZE;

/// The maximum window of a zstd frame. A compressor needs no larger window than a cluster, which has
/// at most 2 MiB, but the zstd specification recommends that a decoder accepts 8 MiB.
const MAX_WINDOW: u64 = 8 << 20;

/// The size of the marker in front of a compressed grain of a VMDK image: the first sector of the
/// grain, and the size of the compressed data.
pub(crate) const GRAIN_MARKER_SIZE: usize = 12;

/// A part of a disk that a reader has to decode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Block {
    /// The first sector of the disk in the block. Another image can hide it.
    pub(crate) first_sector: u64,
    /// The position of the stored form in its file.
    pub(crate) position: u64,
    /// The maximum size of the stored form.
    pub(crate) size: u32,
    /// The size of the content.
    pub(crate) content_size: u32,
    /// The index of the file.
    pub(crate) file: u8,
    /// The encoding of the stored form.
    pub(crate) encoding: Encoding,
}

/// The encoding of a block.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Encoding {
    /// The content itself, followed by zeros.
    Stored,
    /// Deflate, without a header.
    Deflate,
    /// A zstd frame.
    Zstd,
    /// A grain of a VMDK image: a marker with the exact size, and deflate with a zlib header.
    Grain,
}

/// The reason why a block cannot be decoded.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum BlockError {
    /// The compressed data is invalid, or its content is too short.
    #[error("the compressed cluster for sector {sector} of the image is invalid")]
    Invalid {
        /// The first sector of the block.
        sector: u64,
    },
    /// The host cannot read the file.
    #[error("cannot read the compressed cluster for sector {sector}: {source}")]
    Read {
        /// The first sector of the block.
        sector: u64,
        /// The cause.
        source: std::io::Error,
    },
}

impl Block {
    /// Returns the index of the file, like [`Place::File`](crate::Place::File).
    #[must_use]
    pub fn file(&self) -> usize {
        usize::from(self.file)
    }

    /// Returns the position of the stored form in the file.
    #[must_use]
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Returns the size of the stored form, with other data behind it if the format does not contain
    /// the exact size.
    #[must_use]
    pub fn stored_size(&self) -> usize {
        size_in_memory(self.size)
    }

    /// Returns the size of the content.
    #[must_use]
    pub fn content_size(&self) -> usize {
        size_in_memory(self.content_size)
    }

    /// Returns the position of a sector in the content.
    #[must_use]
    pub fn offset_of(&self, sector: u64) -> usize {
        let offset = sector.saturating_sub(self.first_sector);
        usize::try_from(offset.saturating_mul(SECTOR_SIZE)).unwrap_or(usize::MAX)
    }

    /// Decodes the stored form into `content`, which must have the size of the content.
    ///
    /// # Errors
    ///
    /// Fails if the stored form is invalid. `content` is undefined then.
    pub fn decode(&self, stored: &[u8], content: &mut [u8]) -> Result<(), BlockError> {
        let is_valid = match self.encoding {
            Encoding::Stored => copy(stored, content),
            Encoding::Deflate => inflate(stored, content, 0),
            Encoding::Zstd => decompress_zstd(stored, content).is_some(),
            Encoding::Grain => inflate_grain(stored, content).unwrap_or(false),
        };
        if is_valid {
            Ok(())
        } else {
            Err(BlockError::Invalid {
                sector: self.first_sector,
            })
        }
    }
}

/// Returns a size as the size of a buffer. An address has at least 32 bits.
fn size_in_memory(size: u32) -> usize {
    usize::try_from(size).unwrap_or(usize::MAX)
}

/// Copies the stored bytes, and fills the remainder with zeros.
fn copy(stored: &[u8], content: &mut [u8]) -> bool {
    let Some((start, rest)) = content.split_at_mut_checked(stored.len()) else {
        return false;
    };
    start.copy_from_slice(stored);
    rest.fill(0);
    true
}

/// Decompresses deflate data. Returns whether it fills `content`. Other data can follow, because
/// qcow2 stores only the number of sectors.
fn inflate(stored: &[u8], content: &mut [u8], flags: u32) -> bool {
    let mut state = Box::<DecompressorOxide>::default();
    let flags = flags | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    let (status, _, size) = decompress(&mut state, stored, content, 0, flags);
    let is_valid = matches!(status, TINFLStatus::Done | TINFLStatus::HasMoreOutput);
    is_valid && size == content.len()
}

/// Decompresses a grain with its marker. Returns nothing if the marker is invalid.
fn inflate_grain(stored: &[u8], content: &mut [u8]) -> Option<bool> {
    let (marker, rest) = stored.split_at_checked(GRAIN_MARKER_SIZE)?;
    let size = u32::from_le_bytes(marker.last_chunk().copied()?);
    let compressed = rest.get(..size_in_memory(size))?;
    let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER;
    Some(inflate(compressed, content, flags))
}

/// Decompresses a zstd frame. Returns nothing unless it fills `content`. Other data can follow.
fn decompress_zstd(mut stored: &[u8], content: &mut [u8]) -> Option<()> {
    let mut decoder = FrameDecoder::new();
    decoder.set_max_window_size(MAX_WINDOW);
    decoder.reset(&mut stored).ok()?;
    let mut rest = content;
    while !rest.is_empty() {
        let is_finished = decoder.is_finished();
        if !is_finished {
            let step = BlockDecodingStrategy::UptoBlocks(1);
            decoder.decode_blocks(&mut stored, step).ok()?;
        }
        let size = ruzstd::io::Read::read(&mut decoder, rest).ok()?;
        if size == 0 && is_finished {
            return None;
        }
        rest = rest.get_mut(size..)?;
    }
    Some(())
}
