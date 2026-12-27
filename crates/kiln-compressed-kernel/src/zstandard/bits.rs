//! Readers for the two directions of bit streams.

use kiln_units::ByteSize;

use crate::error::Corrupt;

/// The minimum number of bits in the buffer of a [`BackwardBits`] after a refill, unless the stream
/// ends earlier.
pub(super) const REFILLED: u32 = 32;

/// A stream that is written forward and read backward, from the highest bit of its last byte. The
/// highest set bit only marks the end.
#[derive(Clone, Debug)]
pub(super) struct BackwardBits<'bytes> {
    /// The bytes that are not in the buffer.
    unread: &'bytes [u8],
    /// The next bits, starting with the highest one. All bits after them are zero.
    buffer: u64,
    /// The number of bits in the buffer.
    count: u32,
}

impl<'bytes> BackwardBits<'bytes> {
    /// Returns a reader for a stream, or an error if the stream has no end mark.
    pub(super) fn new(bytes: &'bytes [u8]) -> Result<Self, Corrupt> {
        let mut bits = Self {
            unread: bytes,
            buffer: 0,
            count: 0,
        };
        bits.refill();
        let zeros = bits.buffer.leading_zeros();
        if zeros >= u8::BITS {
            return Err(Corrupt);
        }
        bits.skip(zeros.saturating_add(1))?;
        Ok(bits)
    }

    /// Fills the buffer to at least [`REFILLED`] bits, if the stream has as many.
    #[inline]
    pub(super) fn refill(&mut self) {
        if self.count > REFILLED {
            return;
        }
        if let Some((unread, word)) = self.unread.split_last_chunk() {
            let word = u64::from(u32::from_le_bytes(*word));
            self.buffer |= word << REFILLED.saturating_sub(self.count);
            self.count = self.count.saturating_add(u32::BITS);
            self.unread = unread;
            return;
        }
        while self.count <= REFILLED
            && let Some((byte, unread)) = self.unread.split_last()
        {
            self.buffer |= u64::from(*byte) << 56_u32.saturating_sub(self.count);
            self.count = self.count.saturating_add(u8::BITS);
            self.unread = unread;
        }
    }

    /// Returns the next bits from the buffer. Bits after the end of the stream are zero.
    #[inline]
    pub(super) fn peek(&self, count: u32) -> usize {
        let unused = u64::BITS.saturating_sub(count);
        // A shift by all bits is out of range.
        let bits = self.buffer.checked_shr(unused).unwrap_or(0);
        ByteSize::from_bytes(bits).as_usize()
    }

    /// Skips bits in the buffer. Fails if the stream has fewer bits.
    #[inline]
    pub(super) fn skip(&mut self, count: u32) -> Result<(), Corrupt> {
        self.count = self.count.checked_sub(count).ok_or(Corrupt)?;
        self.buffer = self.buffer.checked_shl(count).unwrap_or(0);
        Ok(())
    }

    /// Reads bits from the buffer. Between two refills, up to [`REFILLED`] bits can be read. Fails if
    /// the stream has fewer bits.
    #[inline]
    pub(super) fn read(&mut self, count: u32) -> Result<usize, Corrupt> {
        let bits = self.peek(count);
        self.skip(count)?;
        Ok(bits)
    }

    /// Checks that all bits have been read.
    pub(super) fn finish(&self) -> Result<(), Corrupt> {
        if self.count == 0 && self.unread.is_empty() {
            Ok(())
        } else {
            Err(Corrupt)
        }
    }
}

/// A stream that is read forward, from the lowest bit of its first byte.
#[derive(Clone, Debug)]
pub(super) struct ForwardBits<'bytes> {
    /// The complete stream.
    bytes: &'bytes [u8],
    /// The number of read bits.
    position: usize,
}

impl<'bytes> ForwardBits<'bytes> {
    /// Returns a reader for a stream.
    pub(super) fn new(bytes: &'bytes [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    /// Returns the next bits, up to 16. Bits after the end of the stream are zero.
    pub(super) fn peek(&self, count: u32) -> u32 {
        let mut word = [0; 4];
        let next = self.bytes.iter().skip(self.position / 8);
        for (to, from) in word.iter_mut().zip(next) {
            *to = *from;
        }
        let bits = u32::from_le_bytes(word) >> (self.position % 8);
        bits & !u32::MAX.checked_shl(count).unwrap_or(0)
    }

    /// Skips bits, also after the end of the stream.
    pub(super) fn skip(&mut self, count: u32) {
        let count = ByteSize::from_bytes(count.into()).as_usize();
        self.position = self.position.saturating_add(count);
    }

    /// Returns the bytes after the last one from which bits were read. Fails if bits were read after
    /// the end of the stream.
    pub(super) fn rest(&self) -> Result<&'bytes [u8], Corrupt> {
        let rest = self.bytes.get(self.position.div_ceil(8)..);
        rest.ok_or(Corrupt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backward_stream_starts_below_the_end_mark() {
        // The last byte has the end mark and the bits 0110.
        let mut bits = BackwardBits::new(&[0b1010_0101, 0b0001_0110]).unwrap();
        assert_eq!(bits.read(0).unwrap(), 0);
        assert_eq!(bits.read(3).unwrap(), 0b011);
        assert_eq!(bits.read(5).unwrap(), 0b01010);
        assert!(bits.finish().is_err());
        assert_eq!(bits.peek(5), 0b01010, "a zero follows the last bit");
        assert!(bits.clone().read(5).is_err());
        assert_eq!(bits.read(4).unwrap(), 0b0101);
        bits.finish().unwrap();
    }

    #[test]
    fn a_backward_stream_refills_its_buffer() {
        let mut bytes: Vec<u8> = (0..23).collect();
        bytes.push(1);
        let mut bits = BackwardBits::new(&bytes).unwrap();
        for expected in (0..23).rev() {
            bits.refill();
            assert_eq!(bits.read(8).unwrap(), expected);
        }
        bits.finish().unwrap();
    }

    #[test]
    fn a_backward_stream_needs_an_end_mark() {
        for bytes in [&[][..], &[0], &[1, 0]] {
            assert!(BackwardBits::new(bytes).is_err(), "{bytes:?}");
        }
    }

    #[test]
    fn a_forward_stream_starts_at_the_lowest_bit() {
        let mut bits = ForwardBits::new(&[0b1010_0101, 0b0001_0110, 7]);
        assert_eq!(bits.peek(3), 0b101);
        bits.skip(3);
        assert_eq!(bits.peek(8), 0b1101_0100);
        assert_eq!(bits.rest().unwrap(), [0b0001_0110, 7]);
        bits.skip(8);
        assert_eq!(bits.rest().unwrap(), [7]);
        bits.skip(14);
        assert_eq!(bits.peek(16), 0);
        assert!(bits.rest().is_err());
    }
}
