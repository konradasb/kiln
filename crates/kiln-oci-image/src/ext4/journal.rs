//! The journal, in which the kernel records changes of the metadata before it makes them.
//!
//! A new journal is empty. Only its first block contains something: a superblock of its own, whose
//! numbers are in big-endian order.

use zerocopy::big_endian::U32;
use zerocopy::{Immutable, IntoBytes};

use super::BLOCK_SIZE;

/// The magic number of each block in the journal that is not a copy.
const MAGIC: U32 = U32::new(0xc03b_3998);

/// The type of the block: a superblock in version 2.
const SUPERBLOCK_V2: U32 = U32::new(4);

/// The superblock of the journal. The rest of its block is zero.
#[derive(Immutable, IntoBytes)]
#[repr(C)]
pub(super) struct JournalSuperblock {
    /// The magic number.
    magic: U32,
    /// The type of the block.
    kind: U32,
    /// The number of the transaction, which this type of block does not have.
    transaction: U32,
    /// The size of a block.
    block_size: U32,
    /// The number of blocks.
    blocks: U32,
    /// The first block for transactions.
    first: U32,
    /// The number of the first transaction.
    first_transaction: U32,
    /// The block with the first transaction, or zero if the journal is empty.
    start: U32,
    /// The error of an aborted journal.
    error: U32,
    /// The features. The kernel enables the ones that it needs when it mounts the filesystem.
    features: [U32; 3],
    /// The UUID, which is the one of the filesystem.
    uuid: [u8; 16],
    /// The number of filesystems that use the journal.
    users: U32,
}

impl JournalSuperblock {
    /// Returns the superblock of an empty journal.
    pub(super) fn new(blocks: u32, uuid: [u8; 16]) -> Self {
        Self {
            magic: MAGIC,
            kind: SUPERBLOCK_V2,
            transaction: U32::ZERO,
            block_size: U32::new(BLOCK_SIZE),
            blocks: U32::new(blocks),
            first: U32::new(1),
            first_transaction: U32::new(1),
            start: U32::ZERO,
            error: U32::ZERO,
            features: [U32::ZERO; 3],
            uuid,
            users: U32::new(1),
        }
    }
}
