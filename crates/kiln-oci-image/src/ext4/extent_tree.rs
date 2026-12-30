//! The list of the extents of a file.
//!
//! An inode has space for four extents. A file with more has a tree of blocks, and the inode
//! contains its root.

use kiln_crc32c::continue_crc32c;
use zerocopy::little_endian::{U16, U32};
use zerocopy::{Immutable, IntoBytes};

use super::inode::{halves, words};
use super::{BLOCK_SIZE_USIZE, Extent, MAX_EXTENT_LENGTH, VolumeError};

/// The magic number of a node.
const MAGIC: u16 = 0xf30a;

/// The size of the header, an extent, and a reference to a node.
const ENTRY_SIZE: usize = 12;

/// The size of the root in an inode.
pub(super) const ROOT_SIZE: usize = 60;

/// The number of entries in the root.
const ROOT_CAPACITY: usize = ROOT_SIZE / ENTRY_SIZE - 1;

/// The number of entries in a block. The checksum follows.
const BLOCK_CAPACITY: usize = BLOCK_SIZE_USIZE / ENTRY_SIZE - 1;

/// The header of a node.
#[derive(Immutable, IntoBytes)]
#[repr(C)]
struct Header {
    /// The magic number.
    magic: U16,
    /// The number of entries.
    entries: U16,
    /// The number of entries for which the node has space.
    capacity: U16,
    /// The number of levels below the node.
    depth: U16,
    /// A number that Linux does not use.
    generation: U32,
}

/// An extent, in a node without levels below it.
#[derive(Immutable, IntoBytes)]
#[repr(C)]
struct Leaf {
    /// The first block in the file.
    logical: U32,
    /// The number of blocks.
    length: U16,
    /// The high bits of the first block on the disk.
    physical_high: U16,
    /// The low bits of the first block on the disk.
    physical_low: U32,
}

/// A reference to a node on the next level.
#[derive(Immutable, IntoBytes)]
#[repr(C)]
struct Reference {
    /// The first block in the file that the node describes.
    logical: U32,
    /// The low bits of the block with the node.
    node_low: U32,
    /// The high bits of the block with the node.
    node_high: U16,
    /// Unused bytes.
    reserved: U16,
}

/// An entry of a node, with the first block in the file.
type Entry = (u32, [u8; ENTRY_SIZE]);

/// Divides the number of a block into its low 32 bits and its high 16 bits.
fn split(block: u64) -> (U32, U16) {
    let (low, high) = words(block);
    (low, halves(high.get()).0)
}

/// Returns the entry for an extent.
fn leaf(extent: &Extent) -> Entry {
    let (physical_low, physical_high) = split(extent.physical);
    let leaf = Leaf {
        logical: U32::new(extent.logical),
        length: U16::new(extent.length),
        physical_high,
        physical_low,
    };
    (extent.logical, zerocopy::transmute!(leaf))
}

/// Returns the entry for a node in a block.
fn reference(logical: u32, block: u64) -> Entry {
    let (node_low, node_high) = split(block);
    let reference = Reference {
        logical: U32::new(logical),
        node_low,
        node_high,
        reserved: U16::ZERO,
    };
    (logical, zerocopy::transmute!(reference))
}

/// Writes a node.
fn write_node(space: &mut [u8], entries: &[Entry], capacity: usize, depth: u16) {
    // Both numbers are at most the capacity of a block.
    let number = |count: usize| U16::new(count.try_into().unwrap_or(u16::MAX));
    let header = Header {
        magic: U16::new(MAGIC),
        entries: number(entries.len()),
        capacity: number(capacity),
        depth: U16::new(depth),
        generation: U32::ZERO,
    };
    let header: [u8; ENTRY_SIZE] = zerocopy::transmute!(header);
    let entries = entries.iter().map(|(_, entry)| entry);
    let (places, _) = space.as_chunks_mut::<ENTRY_SIZE>();
    for (place, entry) in places
        .iter_mut()
        .zip(std::iter::once(&header).chain(entries))
    {
        *place = *entry;
    }
}

/// Returns the number of blocks for the tree of a file with this number of extents.
pub(super) fn block_count(extents: usize) -> usize {
    let mut total = 0_usize;
    let mut entries = extents;
    while entries > ROOT_CAPACITY {
        entries = entries.div_ceil(BLOCK_CAPACITY);
        total = total.saturating_add(entries);
    }
    total
}

/// Creates the tree of a file. `write_block` allocates and writes a block, and returns its
/// position. `seed` is the start of the checksums. Returns the root.
pub(super) fn write(
    extents: &[Extent],
    seed: u32,
    mut write_block: impl FnMut(&[u8; BLOCK_SIZE_USIZE]) -> Result<u64, VolumeError>,
) -> Result<[u8; ROOT_SIZE], VolumeError> {
    let mut entries: Vec<Entry> = extents.iter().map(leaf).collect();
    let mut depth = 0;
    while entries.len() > ROOT_CAPACITY {
        let mut references = Vec::with_capacity(entries.len().div_ceil(BLOCK_CAPACITY));
        for node in entries.chunks(BLOCK_CAPACITY) {
            let mut block = [0; BLOCK_SIZE_USIZE];
            write_node(&mut block, node, BLOCK_CAPACITY, depth);
            if let Some((content, end)) = block.split_last_chunk_mut::<4>() {
                *end = continue_crc32c(seed, content).to_le_bytes();
            }
            let logical = node.first().map_or(0, |(logical, _)| *logical);
            references.push(reference(logical, write_block(&block)?));
        }
        entries = references;
        depth = depth.saturating_add(1);
    }
    let mut root = [0; ROOT_SIZE];
    write_node(&mut root, &entries, ROOT_CAPACITY, depth);
    Ok(root)
}

/// Adds a block to the end of a file.
pub(super) fn append(extents: &mut Vec<Extent>, block: u64) {
    if let Some(last) = extents.last_mut()
        && last.blocks().end == block
        && last.length < MAX_EXTENT_LENGTH
    {
        last.length = last.length.saturating_add(1);
        return;
    }
    let logical = extents
        .last()
        .map_or(0, |last| last.logical.saturating_add(last.length.into()));
    extents.push(Extent {
        logical,
        physical: block,
        length: 1,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_number_of_blocks_is_known_in_advance() {
        // The root has 4 entries, and a block has 340.
        for (count, blocks) in [
            (0, 0),
            (4, 0),
            (5, 1),
            (340, 1),
            (341, 2),
            (1360, 4),
            (1361, 6),
        ] {
            let extents: Vec<_> = (0..count)
                .map(|number| Extent {
                    logical: number,
                    physical: u64::from(number) * 2,
                    length: 1,
                })
                .collect();
            let mut written = 0;
            let write_block = |_: &_| {
                written += 1;
                Ok(1)
            };
            write(&extents, 0, write_block).unwrap();
            assert_eq!(written, blocks, "{count} extents");
            assert_eq!(block_count(extents.len()), blocks);
        }
    }
}
