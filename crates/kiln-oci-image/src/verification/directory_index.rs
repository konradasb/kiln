//! A check of directories: the blocks with entries, and the index over them.
//!
//! The check follows the algorithm of the kernel. It finds each name through the index, and also
//! compares the index with the names in the blocks.

use super::disk_contents::{checksum, u16_at, u32_at};
use super::memory_disk::BLOCK;

/// The size of the checksum at the end of a block with entries.
const TAIL: usize = 12;

/// A name, the number of the inode, and the type.
pub(crate) type Entry = (Vec<u8>, u32, u8);

/// Reads the entries of a block up to a position.
fn read_entries(block: &[u8], end: usize) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut position = 0;
    while position < end {
        let length = usize::from(u16_at(block, position + 4));
        let name_length = usize::from(block[position + 6]);
        assert!(length >= name_length + 8 && length.is_multiple_of(4));
        let name = block[position + 8..position + 8 + name_length].to_vec();
        entries.push((name, u32_at(block, position), block[position + 7]));
        position += length;
    }
    assert_eq!(position, end);
    entries
}

/// Reads a block with entries, and checks its checksum.
fn read_leaf(block: &[u8], seed: u32) -> Vec<Entry> {
    let (content, tail) = block.split_at(BLOCK - TAIL);
    assert_eq!(tail[..8], [0, 0, 0, 0, 12, 0, 0, 0xde]);
    assert_eq!(checksum(seed, content), u32_at(tail, 8));
    read_entries(block, BLOCK - TAIL)
}

/// Reads all entries of a directory without an index.
pub(crate) fn read_linear(blocks: &[Vec<u8>], seed: u32) -> Vec<Entry> {
    let entries = blocks.iter().flat_map(|block| read_leaf(block, seed));
    entries.collect()
}

/// A directory with an index.
struct Index<'blocks, Hash> {
    /// The blocks.
    blocks: &'blocks [Vec<u8>],
    /// The start of the checksums.
    seed: u32,
    /// The function for the hash of a name.
    hash_of: Hash,
    /// The number of levels between the root and the blocks with entries.
    levels: u8,
}

/// Reads all entries of a directory with an index, and checks the index.
///
/// # Panics
///
/// Panics if the kernel could not find a name.
pub(crate) fn read_indexed(
    blocks: &[Vec<u8>],
    seed: u32,
    hash_of: impl Fn(&[u8]) -> u32,
) -> Vec<Entry> {
    let root = &blocks[0];
    // Without the index, the root is a block with two entries.
    let mut entries = read_entries(root, BLOCK);
    assert_eq!(entries.len(), 2);
    assert_eq!((u16_at(root, 4), u16_at(root, 16)), (12, 4084));
    // Unused bytes, half MD4, and the size of these fields.
    assert_eq!(root[24..30], [0, 0, 0, 0, 1, 8]);
    assert!(root[30] <= 1, "{} levels", root[30]);
    assert_eq!(root[31], 0);
    let index = Index {
        blocks,
        seed,
        hash_of,
        levels: root[30],
    };

    let mut used = vec![0];
    let mut leaves = index.node(0);
    if index.levels == 1 {
        let nodes = leaves;
        used.extend(nodes.iter().map(|(_, block)| *block));
        leaves = Vec::new();
        for (hash, node) in nodes {
            let mut children = index.node(node);
            // The first hash of a node is only in its parent.
            children[0].0 = hash;
            leaves.extend(children);
        }
    }
    used.extend(leaves.iter().map(|(_, block)| *block));
    used.sort_unstable();
    assert!(used.into_iter().eq(0..blocks.len()), "unused blocks");

    let mut previous = None;
    for (position, (hash, block)) in leaves.into_iter().enumerate() {
        let leaf = read_leaf(&blocks[block], seed);
        let hashes: Vec<_> = leaf
            .iter()
            .map(|(name, ..)| (index.hash_of)(name))
            .collect();
        let lowest = *hashes.iter().min().unwrap();
        assert!(previous.is_none_or(|previous| previous <= lowest));
        // The first hash of the whole index is not stored.
        if position > 0 {
            let continues = previous == Some(lowest);
            assert_eq!(hash, lowest | u32::from(continues), "block {block}");
        }
        previous = hashes.into_iter().max();
        for (name, inode, _) in &leaf {
            assert_eq!(index.find(name), Some(*inode), "{}", name.escape_ascii());
        }
        entries.extend(leaf);
    }
    entries
}

impl<Hash: Fn(&[u8]) -> u32> Index<'_, Hash> {
    /// Reads the entries of an index block. Each is a hash and a block.
    fn node(&self, number: usize) -> Vec<(u32, usize)> {
        let block = &self.blocks[number];
        let start = if number == 0 { 32 } else { 8 };
        if number > 0 {
            assert_eq!(block[..8], [0, 0, 0, 0, 0, 16, 0, 0]);
        }
        let capacity = usize::from(u16_at(block, start));
        assert_eq!(start + capacity * 8 + 8, BLOCK);
        let count = usize::from(u16_at(block, start + 2));
        assert!((1..=capacity).contains(&count));
        let end = start + count * 8;
        assert!(block[end..BLOCK - 4].iter().all(|byte| *byte == 0));
        let sum = checksum(checksum(self.seed, &block[..end]), &[0; 8]);
        assert_eq!(sum, u32_at(block, BLOCK - 4), "block {number}");
        let entries = block[start..end].chunks(8).enumerate();
        let entries: Vec<_> = entries
            .map(|(position, entry)| {
                let hash = if position == 0 { 0 } else { u32_at(entry, 0) };
                (hash, u32_at(entry, 4) as usize)
            })
            .collect();
        assert!(entries.is_sorted_by(|(one, _), (next, _)| one <= next));
        entries
    }

    /// Finds the inode of a name like the kernel.
    fn find(&self, name: &[u8]) -> Option<u32> {
        let hash = (self.hash_of)(name);
        // The kernel descends to the last block whose hash is not greater.
        let mut path = Vec::new();
        let mut block = 0;
        for _ in 0..=self.levels {
            let entries = self.node(block);
            let position = entries.iter().rposition(|(first, _)| *first <= hash)?;
            block = entries[position].1;
            path.push((entries, position));
        }
        loop {
            let leaf = read_leaf(&self.blocks[block], self.seed);
            if let Some((_, inode, _)) = leaf.iter().find(|(other, ..)| other == name) {
                return Some(*inode);
            }
            // It continues with the next block only if this starts with the same hash.
            let level = path
                .iter()
                .rposition(|(entries, position)| position + 1 < entries.len())?;
            path.truncate(level + 1);
            let (entries, position) = path.last_mut()?;
            *position += 1;
            let (next, child) = entries[*position];
            if next & !1 != hash {
                return None;
            }
            block = child;
            while path.len() <= usize::from(self.levels) {
                let entries = self.node(block);
                block = entries[0].1;
                path.push((entries, 0));
            }
        }
    }
}

/// Computes the hash `half_md4` of a name with signed bytes.
pub(crate) fn half_md4(name: &[u8], seed: &[u8]) -> u32 {
    let mut state: Vec<u32> = (0..4).map(|word| u32_at(seed, word * 4)).collect();
    assert!(state.iter().any(|word| *word != 0));
    for start in (0..name.len()).step_by(32) {
        let rest = &name[start..];
        let mut words = [0; 8];
        for (index, word) in words.iter_mut().enumerate() {
            *word = (rest.len() as u32) * 0x0101_0101;
            for byte in rest.iter().skip(index * 4).take(4) {
                *word = (*word << 8).wrapping_add_signed(byte.cast_signed().into());
            }
        }
        let [mut a, mut b, mut c, mut d] = state[..] else {
            unreachable!()
        };
        // The words of the three rounds, and the rotations.
        for (index, shift) in [0, 1, 2, 3, 4, 5, 6, 7].into_iter().zip(ROTATIONS[0]) {
            let sum = a.wrapping_add((b & c) | (!b & d));
            let sum = sum.wrapping_add(words[index]);
            (a, b, c, d) = (d, sum.rotate_left(shift), b, c);
        }
        for (index, shift) in [1, 3, 5, 7, 0, 2, 4, 6].into_iter().zip(ROTATIONS[1]) {
            let sum = a.wrapping_add((b & c) | (b & d) | (c & d));
            let sum = sum
                .wrapping_add(words[index])
                .wrapping_add(0o13_240_474_631);
            (a, b, c, d) = (d, sum.rotate_left(shift), b, c);
        }
        for (index, shift) in [3, 7, 2, 6, 1, 5, 0, 4].into_iter().zip(ROTATIONS[2]) {
            let sum = a.wrapping_add(b ^ c ^ d);
            let sum = sum
                .wrapping_add(words[index])
                .wrapping_add(0o15_666_365_641);
            (a, b, c, d) = (d, sum.rotate_left(shift), b, c);
        }
        for (word, change) in state.iter_mut().zip([a, b, c, d]) {
            *word = word.wrapping_add(change);
        }
    }
    match state[1] & !1 {
        // This number stands for the end of a directory.
        0xffff_fffe => 0xffff_fffc,
        hash => hash,
    }
}

/// The rotations of the steps in each round of half MD4.
const ROTATIONS: [[u32; 8]; 3] = [
    [3, 7, 11, 19, 3, 7, 11, 19],
    [3, 5, 9, 13, 3, 5, 9, 13],
    [3, 9, 11, 15, 3, 9, 11, 15],
];
