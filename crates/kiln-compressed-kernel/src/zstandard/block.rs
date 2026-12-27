//! Blocks, the parts of a frame that are decoded one after another.

use std::io::Read;

use super::literals::LiteralsDecoder;
use super::sequences::{Sequence, SequenceDecoder};
use crate::DecodeError;
use crate::error::Corrupt;
use crate::output::Output;

/// The maximum size of a block, compressed and decoded.
pub(super) const BLOCK_LIMIT: usize = 128 << 10;

/// The decoder of blocks.
#[derive(Debug, Default)]
pub(super) struct BlockDecoder {
    /// The decoder of the literals.
    literals: LiteralsDecoder,
    /// The decoder of the sequences.
    sequences: SequenceDecoder,
    /// The content of the current block in the file.
    compressed: Vec<u8>,
    /// The decoded part of the current block.
    decoded: DecodedBlock,
}

impl BlockDecoder {
    /// Returns an uncompressed block.
    pub(super) fn copy(
        &mut self,
        source: &mut impl Read,
        size: usize,
    ) -> Result<&[u8], DecodeError> {
        self.decoded.clear();
        source.read_exact(self.decoded.extend(size)?)?;
        Ok(self.decoded.bytes())
    }

    /// Returns a block that consists of the same byte.
    pub(super) fn repeat(
        &mut self,
        source: &mut impl Read,
        size: usize,
    ) -> Result<&[u8], DecodeError> {
        let mut byte = [0];
        source.read_exact(&mut byte)?;
        self.decoded.clear();
        self.decoded.extend(size)?.fill(byte[0]);
        Ok(self.decoded.bytes())
    }

    /// Decodes a compressed block. `history` is the output of the previous blocks.
    pub(super) fn decode(
        &mut self,
        source: &mut impl Read,
        size: usize,
        history: &Output<'_>,
    ) -> Result<&[u8], DecodeError> {
        self.compressed.resize(size, 0);
        source.read_exact(&mut self.compressed)?;
        self.decoded.clear();
        let (mut literals, sequences) = self.literals.decode(&self.compressed)?;
        self.sequences.decode(sequences, |sequence| {
            let split = literals.split_at_checked(sequence.literals);
            let (next, rest) = split.ok_or(Corrupt)?;
            literals = rest;
            self.decoded.append(next)?;
            self.decoded.append_match(sequence, history)
        })?;
        self.decoded.append(literals)?;
        Ok(self.decoded.bytes())
    }
}

/// The decoded part of a block.
#[derive(Debug)]
struct DecodedBlock {
    /// The buffer, whose size is always [`BLOCK_LIMIT`].
    buffer: Vec<u8>,
    /// The size of the decoded part.
    size: usize,
}

impl Default for DecodedBlock {
    fn default() -> Self {
        Self {
            buffer: vec![0; BLOCK_LIMIT],
            size: 0,
        }
    }
}

impl DecodedBlock {
    /// Removes the content.
    fn clear(&mut self) {
        self.size = 0;
    }

    /// Returns the content.
    fn bytes(&self) -> &[u8] {
        self.buffer.get(..self.size).unwrap_or_default()
    }

    /// Extends the content, and returns the new part, which has undefined content.
    fn extend(&mut self, count: usize) -> Result<&mut [u8], Corrupt> {
        let start = self.size;
        let end = start.saturating_add(count);
        let part = self.buffer.get_mut(start..end);
        let part = part.ok_or(Corrupt)?;
        self.size = end;
        Ok(part)
    }

    /// Appends bytes.
    fn append(&mut self, bytes: &[u8]) -> Result<(), Corrupt> {
        self.extend(bytes.len())?.copy_from_slice(bytes);
        Ok(())
    }

    /// Appends the match of a sequence. The match can begin in the history, and it can overlap with
    /// its copy.
    fn append_match(
        &mut self,
        sequence: Sequence,
        history: &Output<'_>,
    ) -> Result<(), DecodeError> {
        let mut left = sequence.length;
        // The distance from the start of the match to the start of this block.
        let distance = sequence.offset.saturating_sub(self.size);
        if distance > 0 {
            let count = left.min(distance);
            history.read_back(distance, self.extend(count)?)?;
            left = left.saturating_sub(count);
        }
        // If a part is left, the block contains its start by now. After each copy, the match repeats
        // itself, so the next copy can be twice as long.
        let start = self.size.saturating_sub(sequence.offset);
        while left > 0 {
            let count = left.min(self.size.saturating_sub(start));
            let (decoded, free) = self.buffer.split_at_mut(self.size);
            let source = decoded.get(start..start.saturating_add(count));
            let target = free.get_mut(..count);
            match source.zip(target) {
                Some((source, target)) if count > 0 => target.copy_from_slice(source),
                _ => return Err(Corrupt.into()),
            }
            self.size = self.size.saturating_add(count);
            left = left.saturating_sub(count);
        }
        Ok(())
    }
}
