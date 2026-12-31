//! Parts of a disk that a reader has to decode, such as compressed clusters.

use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
use thiserror::Error;

use crate::image_map::SECTOR_SIZE;

/// The maximum window of a zstd frame. A compressor needs no larger window than a cluster, which
/// has at most 2 MiB, but the zstd specification recommends that a decoder accepts 8 MiB.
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
    /// A grain of a VMDK image: a marker with the exact size, and deflate with a zlib header and a
    /// checksum.
    Grain {
        /// The size of a whole grain, as a power of two. The disk can end within the grain.
        size_exponent: u8,
    },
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

    /// Returns the size of the stored form, with other data behind it if the format does not
    /// contain the exact size.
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
            Encoding::Deflate => inflate_cluster(stored, content),
            Encoding::Zstd => decompress_zstd(stored, content).is_some(),
            Encoding::Grain { size_exponent } => {
                let grain_size = 1_usize.checked_shl(size_exponent.into());
                grain_size.is_some_and(|size| inflate_grain(stored, content, size).is_some())
            }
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

/// Decompresses deflate data. Returns the status and the size of the output.
fn inflate(stored: &[u8], content: &mut [u8], flags: u32) -> (TINFLStatus, usize) {
    let mut state = Box::<DecompressorOxide>::default();
    let flags = flags | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    let (status, _, size) = decompress(&mut state, stored, content, 0, flags);
    (status, size)
}

/// Decompresses a cluster of a qcow2 image. Returns whether it fills `content`. Other data can
/// follow, because the image contains only the number of sectors.
fn inflate_cluster(stored: &[u8], content: &mut [u8]) -> bool {
    let (status, size) = inflate(stored, content, 0);
    let is_valid = matches!(status, TINFLStatus::Done | TINFLStatus::HasMoreOutput);
    is_valid && size == content.len()
}

/// Decompresses a grain with its marker. Returns nothing if the grain is invalid.
///
/// The checksum is at the end of the compressed data, so the output must have space for all of it.
/// If the disk ends within the grain, the image can contain either the whole grain or only the part
/// on the disk.
fn inflate_grain(stored: &[u8], content: &mut [u8], grain_size: usize) -> Option<()> {
    let (marker, rest) = stored.split_at_checked(GRAIN_MARKER_SIZE)?;
    let size = u32::from_le_bytes(marker.last_chunk().copied()?);
    let compressed = rest.get(..size_in_memory(size))?;
    let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER;
    if content.len() >= grain_size {
        let result = inflate(compressed, content, flags);
        return (result == (TINFLStatus::Done, content.len())).then_some(());
    }
    let mut grain = vec![0; grain_size];
    let (status, size) = inflate(compressed, &mut grain, flags);
    let is_valid = status == TINFLStatus::Done && size >= content.len();
    content.copy_from_slice(grain.get(..content.len())?);
    is_valid.then_some(())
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

#[cfg(test)]
mod tests {
    use miniz_oxide::deflate::compress_to_vec_zlib;

    use super::*;

    /// Returns the stored form of a grain.
    fn stored(content: &[u8]) -> Vec<u8> {
        let compressed = compress_to_vec_zlib(content, 6);
        let size = u32::try_from(compressed.len()).unwrap().to_le_bytes();
        [&[0; 8][..], &size, &compressed].concat()
    }

    /// Decodes the first `size` bytes of a grain of 4 KiB.
    fn decoded(stored: &[u8], size: u32) -> Result<Vec<u8>, BlockError> {
        let block = Block {
            first_sector: 0,
            position: 0,
            size: u32::try_from(stored.len()).unwrap(),
            content_size: size,
            file: 0,
            encoding: Encoding::Grain { size_exponent: 12 },
        };
        let mut content = vec![0; block.content_size()];
        block.decode(stored, &mut content)?;
        Ok(content)
    }

    #[test]
    fn a_grain_at_the_end_of_the_disk_can_be_whole_or_short() {
        let content = [7; 4096];
        for size in [1024, 4096] {
            let grain = stored(&content[..size]);
            assert_eq!(decoded(&grain, 1024).unwrap(), content[..1024]);
        }
        assert!(decoded(&stored(&content[..1024]), 4096).is_err());
        assert!(decoded(&stored(&[7; 8192]), 4096).is_err());
        assert!(decoded(&stored(&[7; 8192]), 1024).is_err());
    }

    /// Damaged data often has more output than the original. The checksum follows after all of it.
    #[test]
    fn no_changed_bit_in_a_grain_changes_the_content() {
        let content: Vec<_> = (0..512_u32)
            .flat_map(|number| number.wrapping_mul(0x9e37_79b9).to_be_bytes())
            .chain([7; 2048])
            .collect();
        let mut stored = stored(&content);
        for position in GRAIN_MARKER_SIZE..stored.len() {
            for bit in 0..8 {
                stored[position] ^= 1 << bit;
                for size in [512, 4096] {
                    // Some bits have no effect, such as those for the level of the compression.
                    if let Ok(decoded) = decoded(&stored, size) {
                        assert!(content.starts_with(&decoded), "bit {bit} at {position}");
                    }
                }
                stored[position] ^= 1 << bit;
            }
        }
    }
}
