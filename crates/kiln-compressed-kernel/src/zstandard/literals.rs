//! The literals of a block: the bytes that are not in the history.

use super::block::BLOCK_LIMIT;
use super::huffman::HuffmanCode;
use crate::error::Corrupt;

/// The decoder of the literals.
#[derive(Debug, Default)]
pub(super) struct LiteralsDecoder {
    /// The code of the last block with a code. Later blocks can use it again.
    code: Option<HuffmanCode>,
    /// The literals of the current block.
    literals: Vec<u8>,
}

/// The number of streams with compressed literals.
#[derive(Clone, Copy, Debug)]
enum Streams {
    /// One stream.
    One,
    /// Four streams, which some processors can decode in parallel.
    Four,
}

/// The place of the Huffman code for compressed literals.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CodeSource {
    /// The code precedes the literals.
    Block,
    /// The literals have the same code as those of an earlier block.
    Previous,
}

impl LiteralsDecoder {
    /// Decodes the literals at the start of a block. Returns them and the rest of the block.
    ///
    /// The lowest two bits of the header are the type of the literals. The next two bits determine
    /// the size of the header.
    pub(super) fn decode<'block>(
        &mut self,
        block: &'block [u8],
    ) -> Result<(&[u8], &'block [u8]), Corrupt> {
        let first = *block.first().ok_or(Corrupt)?;
        self.literals.clear();
        let rest = match first & 3 {
            0 => {
                let (size, rest) = read_size(block)?;
                let (literals, rest) = rest.split_at_checked(size).ok_or(Corrupt)?;
                self.literals.extend_from_slice(literals);
                rest
            }
            1 => {
                let (size, rest) = read_size(block)?;
                let (literal, rest) = rest.split_first().ok_or(Corrupt)?;
                self.literals.resize(size, *literal);
                rest
            }
            2 => self.decompress(block, CodeSource::Block)?,
            _ => self.decompress(block, CodeSource::Previous)?,
        };
        Ok((&self.literals, rest))
    }

    /// Decompresses literals. Returns the rest of the block.
    fn decompress<'block>(
        &mut self,
        block: &'block [u8],
        source: CodeSource,
    ) -> Result<&'block [u8], Corrupt> {
        let (header_size, streams, size_bits) = match block.first().map(|first| (first >> 2) & 3) {
            Some(0) => (3, Streams::One, 10),
            Some(1) => (3, Streams::Four, 10),
            Some(2) => (4, Streams::Four, 14),
            _ => (5, Streams::Four, 18),
        };
        let split = block.split_at_checked(header_size);
        let (header, rest) = split.ok_or(Corrupt)?;
        let sizes = little_endian(header) >> 4;
        let mask = !(usize::MAX << size_bits);
        let split = rest.split_at_checked(sizes >> size_bits & mask);
        let (mut compressed, rest) = split.ok_or(Corrupt)?;
        self.literals.resize(checked_size(sizes & mask)?, 0);
        if source == CodeSource::Block {
            let (code, streams) = HuffmanCode::read(compressed)?;
            self.code = Some(code);
            compressed = streams;
        }
        let code = self.code.as_ref().ok_or(Corrupt)?;
        match streams {
            Streams::One => code.decode(compressed, &mut self.literals)?,
            Streams::Four => code.decode_four(compressed, &mut self.literals)?,
        }
        Ok(rest)
    }
}

/// Reads the size of uncompressed or repeated literals. Returns the size and the bytes after it.
fn read_size(block: &[u8]) -> Result<(usize, &[u8]), Corrupt> {
    let (header_size, unused_bits) = match block.first().map(|first| (first >> 2) & 3) {
        Some(1) => (2, 4),
        Some(3) => (3, 4),
        _ => (1, 3),
    };
    let split = block.split_at_checked(header_size);
    let (header, rest) = split.ok_or(Corrupt)?;
    Ok((checked_size(little_endian(header) >> unused_bits)?, rest))
}

/// Returns the number in up to eight bytes.
fn little_endian(bytes: &[u8]) -> usize {
    let bytes = bytes.iter().rev();
    bytes.fold(0, |number, byte| number << 8 | usize::from(*byte))
}

/// Checks that literals fit into a block.
fn checked_size(size: usize) -> Result<usize, Corrupt> {
    if size > BLOCK_LIMIT {
        return Err(Corrupt);
    }
    Ok(size)
}
