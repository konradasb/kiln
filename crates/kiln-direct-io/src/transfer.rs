//! The division of a request into aligned transfers.
//!
//! The kernel can use the buffers of a request directly if their addresses and sizes and the
//! position are aligned. Any other request proceeds in steps through an aligned buffer:
//!
//! ```text
//!            block 0         block 1         block 2         block 3
//!        ┌───────────────┬───────────────┬───────────────┬───────────────┐
//! write          ░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░
//!        └── step 1 ─────┴── step 2 ─────────────────────┴── step 3 ─────┘
//!          read block 0,   write both blocks               read block 3,
//!          change its end,                                 change its start,
//!          write it                                        write it
//! ```
//!
//! A read is simpler: each step reads all blocks around the wanted bytes. The buffer limits the
//! size of a step, and thus the memory that a guest can occupy.

use crate::Alignment;

/// A buffer of a request in the memory of this process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Segment {
    /// The address.
    pub address: usize,
    /// The size in bytes.
    pub size: usize,
}

/// A transfer of whole blocks through an aligned buffer, for the first bytes of a request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlockTransfer {
    /// The position of the first block in the file.
    position: u64,
    /// The size of all blocks in bytes.
    size: usize,
    /// The number of bytes before the first byte of the request.
    skipped: usize,
    /// The number of bytes that belong to the request.
    wanted: usize,
}

impl Alignment {
    /// Returns whether direct I/O can use the buffers of a request at `position` of the file.
    pub fn accepts(self, position: u64, segments: impl IntoIterator<Item = Segment>) -> bool {
        let (memory, block) = (
            usize::from(self.of_memory()),
            usize::from(self.block_size()),
        );
        self.divides(position)
            && segments.into_iter().all(|segment| {
                segment.address.is_multiple_of(memory) && segment.size.is_multiple_of(block)
            })
    }
}

impl BlockTransfer {
    /// Returns the transfer for the start of a read of `size` bytes at `position`. `capacity` is
    /// the size of the buffer, a multiple of 4096.
    #[must_use]
    pub fn of_read(position: u64, size: usize, alignment: Alignment, capacity: usize) -> Self {
        let block = usize::from(alignment.block_size());
        let (start, skipped) = split(position, alignment);
        let wanted = size.min(capacity.saturating_sub(skipped));
        Self {
            position: start,
            // The capacity consists of whole blocks, so the result does not exceed it.
            size: skipped.saturating_add(wanted).next_multiple_of(block),
            skipped,
            wanted,
        }
    }

    /// Returns the transfer for the start of a write of `size` bytes at `position`: either whole
    /// blocks, or a part of a single one. `capacity` is the size of the buffer, a multiple of 4096.
    #[must_use]
    pub fn of_write(position: u64, size: usize, alignment: Alignment, capacity: usize) -> Self {
        let block = usize::from(alignment.block_size());
        let (start, skipped) = split(position, alignment);
        if skipped == 0 && size >= block {
            let size = size.min(capacity);
            let size = size.saturating_sub(size % block);
            return Self {
                position,
                size,
                skipped: 0,
                wanted: size,
            };
        }
        Self {
            position: start,
            size: block,
            skipped,
            wanted: size.min(block.saturating_sub(skipped)),
        }
    }

    /// Returns the position of the first block in the file.
    #[must_use]
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Returns the size of all blocks in bytes.
    #[must_use]
    pub fn size(&self) -> usize {
        self.size
    }

    /// Returns the number of bytes before the first byte of the request.
    #[must_use]
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    /// Returns the number of bytes that belong to the request.
    #[must_use]
    pub fn wanted(&self) -> usize {
        self.wanted
    }

    /// Returns whether a write needs the old content of its block, because the request does not
    /// replace the whole block.
    #[must_use]
    pub fn needs_old_content(&self) -> bool {
        self.wanted < self.size
    }

    /// Returns the number of bytes of the request among the first `transferred` bytes.
    #[must_use]
    pub fn completed(&self, transferred: usize) -> usize {
        transferred.saturating_sub(self.skipped).min(self.wanted)
    }
}

/// Returns the start of the block that contains `position`, and the offset within the block.
fn split(position: u64, alignment: Alignment) -> (u64, usize) {
    let offset = position % u64::from(alignment.block_size());
    // The offset is smaller than the size of a block, which fits in 16 bits.
    let skipped = usize::try_from(offset).unwrap_or(0);
    (position.saturating_sub(offset), skipped)
}

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests;
