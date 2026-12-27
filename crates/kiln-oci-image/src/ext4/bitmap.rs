//! Bitmaps of the blocks and the inodes in a group. A bit is set if the block or the inode is used.

use std::ops::Range;

use super::{BLOCK_SIZE_USIZE, geometry};

/// A block of a bitmap.
pub(super) type Bitmap = [u8; BLOCK_SIZE_USIZE];

/// Returns the bitmap of the blocks in a group, and the number of free ones.
pub(super) fn block_bitmap(free: &[Range<u64>], group: u32) -> (Bitmap, u32) {
    let mut bitmap = [u8::MAX; BLOCK_SIZE_USIZE];
    let mut count = 0;
    let blocks = geometry::blocks_of(group);
    let first = free.partition_point(|range| range.end <= blocks.start);
    let ranges = free.iter().skip(first);
    for range in ranges.take_while(|range| range.start < blocks.end) {
        let start = range.start.max(blocks.start).saturating_sub(blocks.start);
        let end = range.end.min(blocks.end).saturating_sub(blocks.start);
        // The numbers are at most the number of blocks in a group.
        let start = u32::try_from(start).unwrap_or(u32::MAX);
        let end = u32::try_from(end).unwrap_or(u32::MAX);
        clear_bits(&mut bitmap, start..end);
        count = end.saturating_sub(start).saturating_add(count);
    }
    (bitmap, count)
}

/// Returns the bitmap of the inodes in a group. The bits after the last inode are set.
pub(super) fn inode_bitmap(used: u32, per_group: u32) -> Bitmap {
    let mut bitmap = [u8::MAX; BLOCK_SIZE_USIZE];
    clear_bits(&mut bitmap, used..per_group);
    bitmap
}

/// Clears a range of bits.
fn clear_bits(bitmap: &mut Bitmap, bits: Range<u32>) {
    let first_byte = bits.start / 8;
    let bytes = bitmap.iter_mut().zip((0_u32..).step_by(8));
    let skipped = usize::try_from(first_byte).unwrap_or(usize::MAX);
    for (byte, start) in bytes
        .skip(skipped)
        .take_while(|(_, start)| *start < bits.end)
    {
        let first = bits.start.saturating_sub(start).min(8);
        let last = bits.end.saturating_sub(start).min(8);
        // Both numbers are at most 8.
        let [mask, _] = (0xff_u16 << first & !(0xff_u16 << last)).to_le_bytes();
        *byte &= !mask;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bitmap_has_a_bit_for_each_used_block() {
        let start = geometry::blocks_of(1).start;
        let free = [0..10, start + 3..start + 21, start + 32_760..start + 40_000];
        let (bitmap, count) = block_bitmap(&free, 1);
        assert_eq!(count, 18 + 8);
        assert_eq!(bitmap[..4], [0b0000_0111, 0, 0b1110_0000, 0xff]);
        assert_eq!(bitmap[4094..], [0xff, 0]);
    }

    #[test]
    fn a_bitmap_of_inodes_ends_after_the_last_one() {
        let bitmap = inode_bitmap(11, 8192);
        assert_eq!(bitmap[..3], [0xff, 0b0000_0111, 0]);
        assert_eq!(bitmap[1023..1025], [0, 0xff]);
    }
}
