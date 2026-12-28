//! The index of a directory: a tree by which the kernel finds the block with a name.
//!
//! The entries are sorted by the hashes of their names. The first block is the root of the index,
//! which contains the first hash of each block with entries. A large directory has another level of
//! index blocks between the root and the entries:
//!
//! ```text
//! block 0       blocks 1 to n         the other blocks
//! ┌──────┐      ┌─────────────┐       ┌─────────┬─────────┬─────
//! │ root │ ───► │ index nodes │ ────► │ entries │ entries │ …
//! └──────┘      └─────────────┘       └─────────┴─────────┴─────
//! ```
//!
//! The names come from an untrusted image, so many of them can have the same hash. Their entries
//! can continue in the next block, which the lowest bit of its hash in the index tells the kernel.

use kiln_crc32c::continue_crc32c;
use zerocopy::little_endian::{U16, U32};
use zerocopy::{Immutable, IntoBytes};

use super::directory::{self, CAPACITY, DirectoryWriter, FileType, Header};
use super::{BLOCK_SIZE_USIZE, VolumeError};
use crate::limits::MAX_INDEXED_FILES;

/// The space for entries that a new directory uses in a block. The rest is a fifth of the block, as
/// in `e2fsck -D`. Without it, the first new file of the guest would split a block.
pub(super) const LEAF_SIZE: usize = CAPACITY - CAPACITY / 5;

/// The number of an index for `half_md4`. The superblock specifies the sign of the bytes.
const HASH_VERSION: u8 = 1;

/// The size of the last fields in [`Root`].
const ROOT_INFORMATION_SIZE: u8 = 8;

/// The size of an entry of the index: a hash and a block.
const ENTRY_SIZE: usize = 8;

/// The size of the end of a block: four unused bytes and the checksum.
const TAIL_SIZE: usize = 8;

/// The number of entries in the root.
const ROOT_CAPACITY: usize = (BLOCK_SIZE_USIZE - size_of::<Root>() - TAIL_SIZE) / ENTRY_SIZE;

/// The number of entries in another block of the index.
const NODE_CAPACITY: usize = (BLOCK_SIZE_USIZE - size_of::<Header>() - TAIL_SIZE) / ENTRY_SIZE;

/// The maximum number of blocks with names. The kernel supports a third level only with the feature
/// `large_dir`.
const MAX_LEAVES: usize = ROOT_CAPACITY * NODE_CAPACITY;

/// The start of the root. The entries of the directory itself and of its parent are always here.
#[derive(Immutable, IntoBytes)]
#[repr(C)]
struct Root {
    /// The entry of the directory itself.
    own: Header,
    /// Its name.
    own_name: [u8; 4],
    /// The entry of the parent. To a kernel without support for indexes, it fills the block.
    parent: Header,
    /// Its name.
    parent_name: [u8; 4],
    /// Unused bytes.
    reserved: U32,
    /// The function for the hashes.
    hash_version: u8,
    /// The size of these last fields.
    information_size: u8,
    /// The number of levels between the root and the blocks with names.
    levels: u8,
    /// Flags, of which none is defined.
    flags: u8,
}

/// A file in a directory, with the hash of its name.
#[derive(Clone, Copy, Debug)]
pub(super) struct HashedFile<'tree> {
    /// The hash.
    pub(super) hash: u32,
    /// The number of the inode.
    pub(super) inode: u32,
    /// The name.
    pub(super) name: &'tree [u8],
    /// The type.
    pub(super) kind: FileType,
}

/// A block with names.
#[derive(Clone, Copy, Debug)]
struct Leaf {
    /// The hash for the index.
    hash: u32,
    /// The number of names.
    files: usize,
}

/// A directory with an index.
#[derive(Debug)]
pub(super) struct IndexedDirectory<'tree> {
    /// The files, in the order of their hashes.
    files: Vec<HashedFile<'tree>>,
    /// The blocks with names.
    leaves: Vec<Leaf>,
}

/// Returns whether a directory gets an index, unless its names need too many blocks. `size` is the
/// size of its entries. The kernel does not use an index for a single block.
pub(super) fn is_useful(files: usize, size: usize) -> bool {
    size > CAPACITY && files <= MAX_INDEXED_FILES
}

/// Returns the number of blocks of an index.
pub(super) fn block_count(leaves: usize) -> usize {
    node_count(leaves).saturating_add(1)
}

/// Returns the number of index blocks between the root and the blocks with names.
fn node_count(leaves: usize) -> usize {
    if leaves <= ROOT_CAPACITY {
        return 0;
    }
    leaves.div_ceil(NODE_CAPACITY)
}

impl<'tree> IndexedDirectory<'tree> {
    /// Distributes files over blocks. Returns nothing if they need too many blocks for an index.
    pub(super) fn new(mut files: Vec<HashedFile<'tree>>) -> Option<Self> {
        // The names are unique, so the order depends only on them and the seed of the hashes.
        files.sort_unstable_by_key(|file| (file.hash, file.name));
        let leaves = leaves(&files);
        (leaves.len() <= MAX_LEAVES).then_some(Self { files, leaves })
    }

    /// Writes all blocks in their order. `inodes` are those of the directory and its parent, and
    /// `seed` is the start of the checksums.
    pub(super) fn write(
        &self,
        inodes: (u32, u32),
        seed: u32,
        mut write_block: impl FnMut(&[u8; BLOCK_SIZE_USIZE]) -> Result<(), VolumeError>,
    ) -> Result<(), VolumeError> {
        write_index(&self.leaves, inodes, seed, &mut write_block)?;
        let mut writer = DirectoryWriter::new(seed, write_block);
        let mut files = self.files.iter();
        for leaf in &self.leaves {
            for file in files.by_ref().take(leaf.files) {
                writer.add(file.name, file.inode, file.kind)?;
            }
            writer.finish_block()?;
        }
        Ok(())
    }
}

/// Divides sorted files into blocks.
fn leaves(files: &[HashedFile<'_>]) -> Vec<Leaf> {
    let mut leaves: Vec<Leaf> = Vec::new();
    let mut size = 0_usize;
    let mut previous_hash = None;
    for file in files {
        let entry = directory::entry_size(file.name.len());
        size = size.saturating_add(entry);
        match leaves.last_mut() {
            Some(leaf) if size <= LEAF_SIZE => leaf.files = leaf.files.saturating_add(1),
            _ => {
                // The lowest bit tells the kernel to search this block too if it does not find a
                // name with this hash in the previous one.
                let is_continuation = previous_hash == Some(file.hash);
                leaves.push(Leaf {
                    hash: file.hash | u32::from(is_continuation),
                    files: 1,
                });
                size = entry;
            }
        }
        previous_hash = Some(file.hash);
    }
    leaves
}

/// Writes the root and the other blocks of the index. There are at most [`MAX_LEAVES`] leaves.
fn write_index(
    leaves: &[Leaf],
    (number, parent): (u32, u32),
    seed: u32,
    write_block: &mut impl FnMut(&[u8; BLOCK_SIZE_USIZE]) -> Result<(), VolumeError>,
) -> Result<(), VolumeError> {
    let first_leaf = block_count(leaves.len());
    let leaves = leaves.iter().zip(first_leaf..);
    let leaves: Vec<_> = leaves
        .map(|(leaf, block)| Entry::new(leaf.hash, block))
        .collect();
    let has_nodes = first_leaf > 1;
    let nodes = if has_nodes { &*leaves } else { &[] };
    let nodes = nodes.chunks(NODE_CAPACITY);
    let references = nodes.clone().zip(1..).map(|(node, block)| {
        let hash = node.first().map_or(0, |entry| entry.hash.get());
        Entry::new(hash, block)
    });
    let references: Vec<_> = references.collect();

    let root = Root {
        own: Header::new(number, directory::entry_size(1), 1, FileType::Directory),
        own_name: *b".\0\0\0",
        parent: Header::new(
            parent,
            BLOCK_SIZE_USIZE.saturating_sub(directory::entry_size(1)),
            2,
            FileType::Directory,
        ),
        parent_name: *b"..\0\0",
        reserved: U32::ZERO,
        hash_version: HASH_VERSION,
        information_size: ROOT_INFORMATION_SIZE,
        levels: has_nodes.into(),
        flags: 0,
    };
    let entries = if has_nodes { &references } else { &leaves };
    write_block(&index_block(root.as_bytes(), entries, ROOT_CAPACITY, seed))?;
    // To a kernel without support for indexes, the block contains one unused entry.
    let header = Header::unused(BLOCK_SIZE_USIZE);
    for node in nodes {
        write_block(&index_block(header.as_bytes(), node, NODE_CAPACITY, seed))?;
    }
    Ok(())
}

/// An entry of the index.
#[derive(Clone, Copy, Debug, Immutable, IntoBytes)]
#[repr(C)]
struct Entry {
    /// The lowest hash in the block.
    hash: U32,
    /// The number of the block in the directory.
    block: U32,
}

/// The first entry of a block has the hash zero in effect. It contains these numbers instead.
#[derive(Immutable, IntoBytes)]
#[repr(C)]
struct Count {
    /// The number of entries for which the block has space.
    capacity: U16,
    /// The number of entries.
    entries: U16,
}

impl Entry {
    /// Returns an entry. A directory has at most [`MAX_LEAVES`] blocks with names, so the number of
    /// a block has 32 bits.
    fn new(hash: u32, block: usize) -> Self {
        Self {
            hash: U32::new(hash),
            block: U32::new(block.try_into().unwrap_or(u32::MAX)),
        }
    }
}

/// Returns a block of the index that starts with `header`.
fn index_block(
    header: &[u8],
    entries: &[Entry],
    capacity: usize,
    seed: u32,
) -> [u8; BLOCK_SIZE_USIZE] {
    // Both numbers are at most the capacity of a block.
    let number = |count: usize| U16::new(count.try_into().unwrap_or(u16::MAX));
    let count = Count {
        capacity: number(capacity),
        entries: number(entries.len()),
    };
    let entries = entries.as_bytes().get(size_of::<Count>()..);
    let entries = entries.unwrap_or_default();
    let mut block = [0; BLOCK_SIZE_USIZE];
    let content = [header, count.as_bytes(), entries];
    for (byte, value) in block.iter_mut().zip(content.into_iter().flatten()) {
        *byte = *value;
    }
    // The checksum covers the used entries, the unused bytes at the end, and zeros in its place.
    let sum = content
        .into_iter()
        .chain([&[0; TAIL_SIZE][..]])
        .fold(seed, continue_crc32c);
    if let Some(end) = block.last_chunk_mut::<4>() {
        *end = sum.to_le_bytes();
    }
    block
}

#[cfg(test)]
mod tests;
