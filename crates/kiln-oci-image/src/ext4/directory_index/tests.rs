//! Tests of the index with arbitrary hashes, which are equal much more often than real ones.

use proptest::collection::btree_set;
use proptest::prelude::*;

use super::*;
use crate::verification::directory_index::read_indexed;

/// The start of the checksums.
const SEED: u32 = 0x1234_5678;

/// The inodes of the directory and of its parent.
const INODES: (u32, u32) = (20, 30);

/// Returns files with these names, whose hashes come from a function.
fn files(names: &[Vec<u8>], hash_of: impl Fn(&[u8]) -> u32) -> Vec<HashedFile<'_>> {
    let files = names.iter().zip(100..).map(|(name, inode)| HashedFile {
        hash: hash_of(name),
        inode,
        name,
        kind: FileType::File,
    });
    files.collect()
}

/// Returns the blocks of a directory with an index.
fn blocks(files: Vec<HashedFile<'_>>) -> Vec<Vec<u8>> {
    let mut blocks = Vec::new();
    let directory = IndexedDirectory::new(files).unwrap();
    let result = directory.write(INODES, SEED, |block| {
        blocks.push(block.to_vec());
        Ok(())
    });
    result.unwrap();
    blocks
}

/// Writes a directory and reads it again. The reader finds each name through the index.
fn check(names: &[Vec<u8>], hash_of: impl Fn(&[u8]) -> u32) {
    let blocks = blocks(files(names, &hash_of));
    let mut entries = read_indexed(&blocks, SEED, &hash_of).split_off(2);
    entries.sort();
    let mut expected: Vec<_> = files(names, &hash_of)
        .iter()
        .map(|file| (file.name.to_vec(), file.inode, 1))
        .collect();
    expected.sort();
    assert_eq!(entries, expected);

    let size = directory::entries_size(names.iter().map(Vec::len));
    assert!(size <= CAPACITY || blocks.len() <= directory::max_blocks(size));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn every_name_is_found(
        names in btree_set(prop::collection::vec(1_u8.., 1..256), 1..400),
        distinct_hashes in 1_u32..200,
    ) {
        let names: Vec<_> = names.into_iter().collect();
        check(&names, |name| {
            let sum = name.iter().fold(0_u32, |sum, byte| {
                sum.wrapping_mul(31).wrapping_add((*byte).into())
            });
            sum % distinct_hashes * 2
        });
    }
}

#[test]
fn equal_hashes_continue_in_the_next_node() {
    // A block contains twelve of these names, and 50 names have the same hash.
    let names: Vec<_> = (0..12 * (NODE_CAPACITY + 5))
        .map(|number| format!("{number:0>255}").into_bytes())
        .collect();
    let hash_of = |name: &[u8]| {
        let number: u32 = str::from_utf8(name).unwrap().parse().unwrap();
        number / 50 * 2
    };
    let blocks = blocks(files(&names, hash_of));
    assert_eq!(blocks.len(), 1 + 2 + NODE_CAPACITY + 5);
    // The second entry of the root is the second node, after the one with the capacity.
    let second = &blocks[0][size_of::<Root>() + ENTRY_SIZE..][..ENTRY_SIZE];
    let expected = hash_of(&names[12 * NODE_CAPACITY]) | 1;
    assert_eq!(second, Entry::new(expected, 2).as_bytes());
    check(&names, hash_of);
}

#[test]
fn a_block_has_space_for_new_files() {
    let names: Vec<_> = (0..1000_u32)
        .map(|number| format!("{number:0>8}").into_bytes())
        .collect();
    let files = files(&names, |name| u32::from(name[7]) << 8);
    // An entry has 16 bytes.
    assert!(leaves(&files).iter().all(|leaf| leaf.files <= 204));
}

#[test]
fn an_index_has_two_levels_at_most() {
    let leaves = |count| vec![Leaf { hash: 0, files: 1 }; count];
    for (count, nodes) in [
        (1, 0),
        (ROOT_CAPACITY, 0),
        (ROOT_CAPACITY + 1, 1),
        (NODE_CAPACITY + 1, 2),
        (MAX_LEAVES, ROOT_CAPACITY),
    ] {
        let mut blocks = 0;
        let result = write_index(&leaves(count), INODES, SEED, &mut |_| {
            blocks += 1;
            Ok(())
        });
        result.unwrap();
        assert_eq!((blocks, block_count(count)), (nodes + 1, nodes + 1));
    }
    assert!(node_count(MAX_LEAVES + 1) > ROOT_CAPACITY);
}

#[test]
fn a_small_or_extremely_large_directory_has_no_index() {
    assert!(!is_useful(2, CAPACITY));
    assert!(is_useful(2, CAPACITY + 1));
    assert!(is_useful(MAX_INDEXED_FILES, usize::MAX));
    assert!(!is_useful(MAX_INDEXED_FILES + 1, usize::MAX));
    // The limit for the memory of the conversion.
    assert_eq!(size_of::<HashedFile<'_>>() * MAX_INDEXED_FILES, 128 << 20);
}
