//! Huffman codes, which compress the literals.
//!
//! The description of a code contains a weight for each byte. A code word with a weight above zero
//! has `longest + 1 - weight` bits, so a higher weight means a shorter code word.

use super::bits::BackwardBits;
use super::state_table::{Limits, StateTable};
use crate::error::Corrupt;

/// The maximum length of a code word in bits.
const LONGEST: u32 = 11;

/// The limits of the table that compresses the weights.
const WEIGHT_LIMITS: Limits = Limits {
    accuracy: 6,
    // The weights are 0 to 11.
    symbols: 12,
};

/// The maximum number of described weights. The weight of the last byte is implied.
const MAXIMUM_WEIGHTS: usize = 255;

/// The maximum size of compressed weights. A larger number in the header is the sum of this size
/// and the number of uncompressed weights.
const COMPRESSED_LIMIT: usize = 127;

/// A code word.
#[derive(Clone, Copy, Debug, Default)]
struct CodeWord {
    /// The byte that the word stands for.
    byte: u8,
    /// The length in bits.
    length: u8,
}

/// A Huffman code.
#[derive(Clone, Debug)]
pub(super) struct HuffmanCode {
    /// The length of the longest code word in bits.
    longest: u32,
    /// The code word at the start of each possible sequence of `longest` bits.
    words: Vec<CodeWord>,
}

impl HuffmanCode {
    /// Reads the description of a code. Returns the code and the bytes after its description.
    pub(super) fn read(bytes: &[u8]) -> Result<(Self, &[u8]), Corrupt> {
        let (header, rest) = bytes.split_first().ok_or(Corrupt)?;
        let header = usize::from(*header);
        let (weights, rest) = if header > COMPRESSED_LIMIT {
            // Two weights per byte.
            let count = header.saturating_sub(COMPRESSED_LIMIT);
            let split = rest.split_at_checked(count.div_ceil(2));
            let (packed, rest) = split.ok_or(Corrupt)?;
            let weights = packed.iter().flat_map(|byte| [byte >> 4, byte & 15]);
            (weights.take(count).collect(), rest)
        } else {
            let (compressed, rest) = rest.split_at_checked(header).ok_or(Corrupt)?;
            (decode_weights(compressed)?, rest)
        };
        Ok((Self::from_weights(weights)?, rest))
    }

    /// Creates a code from all weights but the last one.
    fn from_weights(mut weights: Vec<u8>) -> Result<Self, Corrupt> {
        // The number of table entries for a code word.
        let share = |weight: u8| match weight {
            0 => 0,
            _ => 1_usize
                .checked_shl(u32::from(weight).saturating_sub(1))
                .unwrap_or(usize::MAX),
        };
        let used = weights
            .iter()
            .fold(0_usize, |sum, weight| sum.saturating_add(share(*weight)));
        let longest = used.checked_ilog2().ok_or(Corrupt)?;
        let longest = longest.saturating_add(1);
        if longest > LONGEST {
            return Err(Corrupt);
        }
        // The last weight completes the table.
        let size = 1_usize.checked_shl(longest).unwrap_or(0);
        let missing = size.saturating_sub(used);
        if !missing.is_power_of_two() {
            return Err(Corrupt);
        }
        let last = missing.trailing_zeros().saturating_add(1);
        weights.push(u8::try_from(last).map_err(|_| Corrupt)?);

        let mut words = Vec::with_capacity(size);
        for weight in 1..=u8::try_from(longest).map_err(|_| Corrupt)? {
            let length = longest.saturating_add(1).saturating_sub(weight.into());
            let length = u8::try_from(length).map_err(|_| Corrupt)?;
            let bytes = (0..=u8::MAX).zip(&weights);
            for (byte, _) in bytes.filter(|(_, other)| **other == weight) {
                let end = words.len().saturating_add(share(weight));
                words.resize(end, CodeWord { byte, length });
            }
        }
        Ok(Self { longest, words })
    }

    /// Decodes a stream that fills `literals` exactly.
    pub(super) fn decode(&self, stream: &[u8], literals: &mut [u8]) -> Result<(), Corrupt> {
        let mut bits = BackwardBits::new(stream)?;
        // A refilled buffer contains at least two code words.
        for pair in literals.chunks_mut(2) {
            bits.refill();
            for literal in pair {
                let word = self.words.get(bits.peek(self.longest));
                let word = word.ok_or(Corrupt)?;
                bits.skip(word.length.into())?;
                *literal = word.byte;
            }
        }
        bits.finish()
    }

    /// Decodes four streams, which fill equal parts of `literals`. The last part may be shorter.
    /// The sizes of the first three streams precede the streams.
    pub(super) fn decode_four(&self, streams: &[u8], literals: &mut [u8]) -> Result<(), Corrupt> {
        let (sizes, mut rest) = streams.split_first_chunk::<6>().ok_or(Corrupt)?;
        let part = literals.len().div_ceil(4);
        let mut literals = literals;
        for size in sizes.as_chunks().0 {
            let size = usize::from(u16::from_le_bytes(*size));
            let (stream, others) = rest.split_at_checked(size).ok_or(Corrupt)?;
            let split = literals.split_at_mut_checked(part);
            let (first, others_of_literals) = split.ok_or(Corrupt)?;
            self.decode(stream, first)?;
            (rest, literals) = (others, others_of_literals);
        }
        self.decode(rest, literals)
    }
}

/// Decodes the weights, which two decoders have written alternately to one stream.
fn decode_weights(bytes: &[u8]) -> Result<Vec<u8>, Corrupt> {
    let (table, stream) = StateTable::read(bytes, WEIGHT_LIMITS)?;
    let mut bits = BackwardBits::new(stream)?;
    let mut current = table.start(&mut bits)?;
    let mut other = table.start(&mut bits)?;
    let mut weights = Vec::with_capacity(MAXIMUM_WEIGHTS);
    while weights.len() < MAXIMUM_WEIGHTS {
        weights.push(current.symbol());
        // The stream ends when it has too few bits for the next state.
        bits.refill();
        if current.advance(&mut bits).is_err() {
            weights.push(other.symbol());
            if weights.len() > MAXIMUM_WEIGHTS {
                break;
            }
            return Ok(weights);
        }
        std::mem::swap(&mut current, &mut other);
    }
    Err(Corrupt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frequent_bytes_have_short_code_words() {
        // Three weights in the direct form: 0 for the byte 0, and 2 and 1 for the next bytes. The
        // implied weight of the byte 3 is 1.
        let (code, rest) = HuffmanCode::read(&[127 + 3, 0x02, 0x10, 99]).unwrap();
        assert_eq!(rest, [99]);
        assert_eq!(code.longest, 2);
        // The end mark, and the code words 1, 00, 01 and 1.
        let mut literals = [0; 4];
        code.decode(&[0b0110_0011], &mut literals).unwrap();
        assert_eq!(literals, [1, 2, 3, 1]);
        // A bit is left, or missing.
        assert!(code.decode(&[0b0110_0011], &mut [0; 3]).is_err());
        assert!(code.decode(&[0b0110_0011], &mut [0; 5]).is_err());
    }

    #[test]
    fn compressed_weights_can_have_127_bytes() {
        const WEIGHTS: usize = 163;
        // A table of 64 states. Its last three states have the weights 2, 1 and 0. The next state
        // after each of them can be any other, and thus needs 6 bits.
        let mut description = vec![127, 0x01, 0x00, 0xc0, 0x0f];
        // 29 weights of 2 and 134 of 1 have a sum of 192, so the implied weight completes a table
        // of 256 entries.
        let states = [61; 29].into_iter().chain([62; WEIGHTS - 29]);
        let mut stream = [0_u8; 123];
        let mut position = WEIGHTS * 6;
        stream[position / 8] |= 1 << (position % 8);
        for state in states {
            position -= 6;
            for bit in (0..6).filter(|bit| state >> bit & 1 != 0) {
                stream[(position + bit) / 8] |= 1 << ((position + bit) % 8);
            }
        }
        description.extend(stream);
        description.push(99);
        let (code, rest) = HuffmanCode::read(&description).unwrap();
        assert_eq!(rest, [99]);
        assert_eq!((code.longest, code.words.len()), (8, 256));
    }

    #[test]
    fn impossible_weights_are_rejected() {
        // The missing share of the table must be a power of two.
        assert!(HuffmanCode::from_weights(vec![3, 1]).is_err());
        assert!(HuffmanCode::from_weights(vec![0, 0]).is_err());
        assert!(HuffmanCode::from_weights(vec![]).is_err());
        assert!(HuffmanCode::from_weights(vec![12]).is_err());
    }
}
