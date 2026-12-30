//! Zstandard, as in RFC 8878: a header, blocks of up to 128 KiB, and a checksum.
//!
//! Kiln has its own decoder because the history of a kernel is too large for a copy. The usual
//! decoders keep the last 128 MiB of the output in their own memory, and return no output before
//! this history is complete. This decoder reads the history from the [`Output`].
//!
//! ```text
//! block ──┬─ literals: bytes that Huffman codes may compress
//!         └─ sequences: (number of literals, offset and length of a match in the history)
//! ```
//!
//! A decoded block alternates between the literals and the matches of its sequences.

mod bits;
mod block;
mod checksum;
mod huffman;
mod literals;
mod sequences;
mod state_table;

use std::io::Read;

use kiln_units::ByteSize;

use crate::DecodeError;
use crate::error::Corrupt;
use crate::output::{Extent, Output, expect_no_other_file};
use block::{BLOCK_LIMIT, BlockDecoder};
use checksum::Checksum;

/// The magic number at the start of a frame.
const MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// The properties of a frame.
#[derive(Clone, Copy, Debug)]
struct FrameHeader {
    /// The size of the output, if the frame declares it.
    content_size: Option<u64>,
    /// Whether a checksum follows the last block.
    has_checksum: bool,
}

/// Decodes a frame. Other data than a second frame is ignored after its end, because Linux appends
/// the size of the kernel.
pub(crate) fn decode(
    source: &mut impl Read,
    output: &mut Output<'_>,
    extent: Extent,
) -> Result<(), DecodeError> {
    let header = read_frame_header(source)?;
    let mut decoder = BlockDecoder::default();
    let mut checksum = Checksum::default();
    loop {
        // The lowest bit marks the last block, the next two bits are its type, and the rest is its
        // size.
        let [low, middle, high] = read(source)?;
        let size = usize::from(low >> 3) | usize::from(middle) << 5 | usize::from(high) << 13;
        let block = match (low >> 1) & 3 {
            _ if size > BLOCK_LIMIT => return Err(Corrupt.into()),
            0 => decoder.copy(source, size)?,
            1 => decoder.repeat(source, size)?,
            2 => decoder.decode(source, size, output)?,
            _ => return Err(Corrupt.into()),
        };
        checksum.update(block);
        output.append(block)?;
        if output.has(extent) {
            return Ok(());
        }
        if low & 1 != 0 {
            break;
        }
    }
    if header.has_checksum && read(source)? != checksum.finish().to_le_bytes() {
        return Err(DecodeError::Invalid {
            problem: "the checksum of its compressed data is wrong",
        });
    }
    let content_size = header.content_size.map(ByteSize::from_bytes);
    if content_size.is_some_and(|size| size != output.size()) {
        return Err(Corrupt.into());
    }
    expect_no_other_file(source, &MAGIC)
}

/// Reads the header of a frame.
///
/// The header declares the size of the history that the decoder has to keep. This decoder ignores
/// it, because it can read the complete output.
fn read_frame_header(source: &mut impl Read) -> Result<FrameHeader, DecodeError> {
    if read(source)? != MAGIC {
        return Err(Corrupt.into());
    }
    let [descriptor] = read(source)?;
    let is_single_segment = descriptor & 1 << 5 != 0;
    let is_reserved_bit_set = descriptor & 1 << 3 != 0;
    let has_dictionary = descriptor & 3 != 0;
    if is_reserved_bit_set || has_dictionary {
        return Err(Corrupt.into());
    }
    if !is_single_segment {
        let [_history_size] = read(source)?;
    }
    let content_size = match descriptor >> 6 {
        0 if !is_single_segment => None,
        0 => Some(u64::from(u8::from_le_bytes(read(source)?))),
        1 => Some(u64::from(u16::from_le_bytes(read(source)?)).saturating_add(256)),
        2 => Some(u64::from(u32::from_le_bytes(read(source)?))),
        _ => Some(u64::from_le_bytes(read(source)?)),
    };
    Ok(FrameHeader {
        content_size,
        has_checksum: descriptor & 1 << 2 != 0,
    })
}

/// Reads a fixed number of bytes.
fn read<const COUNT: usize>(source: &mut impl Read) -> Result<[u8; COUNT], DecodeError> {
    let mut bytes = [0; COUNT];
    source.read_exact(&mut bytes)?;
    Ok(bytes)
}
