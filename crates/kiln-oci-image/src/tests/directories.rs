//! Tests of directories with an index.

use super::*;
use crate::ext4::{EncodedAttributes, Volume};
use crate::file_tree::{FileTree, Node, NodeContent, Place};
use crate::tar::Timestamp;
use crate::verification::directory_index::half_md4;
use crate::verification::{MemoryDisk, check_disk};
use crate::{Digest, DiskFile, DiskSettings};

/// Numbers whose names from [`name_with_equal_hash`] have the same hash on a disk with the identity
/// [`equal_hashes_identity`]. They are from a search over all smaller numbers.
const EQUAL_HASHES: [u64; 30] = [
    0x0,
    0x4485_6cc5,
    0xf83e_fb11,
    0x1_00df_c70e,
    0x1_7f75_7f86,
    0x1_d980_a436,
    0x1_e904_c743,
    0x2_5a49_e54c,
    0x3_eceb_8f8d,
    0x4_4282_9f7e,
    0x4_5a64_3886,
    0x5_e397_5afd,
    0x6_665f_af62,
    0x6_e941_f714,
    0x6_f626_e587,
    0x7_0ca5_70b3,
    0x7_5ed2_6de0,
    0x8_03f0_5c58,
    0x8_0d8f_447f,
    0x8_b360_e335,
    0x9_2e9e_eb90,
    0x9_47ed_e0da,
    0x9_4cd2_1a5b,
    0x9_9df9_367c,
    0xa_55a8_2295,
    0xa_e31a_1e9e,
    0xb_09f0_22b1,
    0xb_8a2e_0f9d,
    0xb_c661_ca3a,
    0xb_fe1f_f8ce,
];

/// Returns the identity of the disk for [`EQUAL_HASHES`]. The seed of the hashes comes from it.
fn equal_hashes_identity() -> Digest {
    Digest::of(b"equal hashes")
}

/// Returns a name with the maximum length.
fn name_with_equal_hash(number: u64) -> String {
    format!("{number:0>255x}")
}

/// Writes a disk with a directory in which the names with equal hashes need more than two blocks.
pub(super) fn write_equal_hashes(disk: &impl DiskFile) {
    let others = (0..60_u64).map(|number| format!("{number:x>255}"));
    let names = EQUAL_HASHES.map(name_with_equal_hash);
    let mut tree = FileTree::new();
    for name in names.into_iter().chain(others) {
        let place = Place::Name {
            directory: FileTree::ROOT,
            name: name.into_bytes().into(),
        };
        let node = Node {
            permissions: 0o644,
            user: 0,
            group: 0,
            modified: Timestamp::default(),
            attributes: EncodedAttributes::None,
            links: 0,
            content: NodeContent::Pipe,
        };
        tree.insert(&place, node, 0).unwrap();
    }
    let settings = DiskSettings {
        free_space: ByteSize::from_bytes(0),
        max_size: MAX_SIZE,
    };
    let volume = Volume::new(disk, settings);
    volume.finish(&tree, &equal_hashes_identity()).unwrap();
}

/// Returns a layer with directories of all sizes that are treated differently.
pub(super) fn directories_layer() -> Vec<u8> {
    let mut writer = ArchiveWriter::default();
    let mut add = |path: String| {
        let header = Header {
            path: path.as_bytes(),
            ..Header::default()
        };
        writer.add(&header, b"");
    };
    // The entries need 253 × 16 + 12 + 24 bytes, which is the whole space of a block.
    for directory in ["one-block", "two-blocks"] {
        for number in 0..253 {
            add(format!("{directory}/{number:0>8}"));
        }
        add(format!("{directory}/last"));
    }
    add("two-blocks/more".to_owned());
    // The hash fills the rest of a name with its length, so both names of a pair have one hash.
    for number in 0..3000 {
        let start = format!("{number:x>28}");
        add(format!("pairs/{start}end"));
        add(format!("pairs/{start}\x1fend"));
    }
    // Twelve of these names need a block, and the root has space for 507 blocks.
    for number in 0..12 * 520 {
        add(format!("two-levels/{number:n>250}"));
    }
    writer.finish()
}

#[test]
fn a_directory_with_several_blocks_has_an_index() {
    // The conversion also checks the index, and finds every name through it.
    let files = convert(&[directories_layer()]).unwrap();
    for (path, has_index) in [
        ("", false),
        ("one-block", false),
        ("two-blocks", true),
        ("pairs", true),
        ("two-levels", true),
    ] {
        assert_eq!(files[path].has_index, has_index, "{path}");
    }
    assert_eq!(files["one-block"].size, 4096);
    // The root of the index, and two blocks with names.
    assert_eq!(files["two-blocks"].size, 3 * 4096);
    // The root, two nodes, and the blocks with names.
    assert_eq!(files["two-levels"].size, (1 + 2 + 520) * 4096);
}

#[test]
fn names_with_equal_hashes_are_found() {
    let identity = equal_hashes_identity().to_string();
    let digits = identity.split_once(':').unwrap().1;
    let (seed, _) = digits.as_bytes()[32..].as_chunks::<2>();
    let seed: Vec<_> = seed
        .iter()
        .map(|digits| u8::from_str_radix(str::from_utf8(digits).unwrap(), 16).unwrap())
        .collect();
    for number in EQUAL_HASHES {
        let name = name_with_equal_hash(number);
        assert_eq!(half_md4(name.as_bytes(), &seed), 0xf64f_0016, "{number:x}");
    }

    let disk = MemoryDisk::default();
    write_equal_hashes(&disk);
    let contents = check_disk(&disk);
    assert!(contents.files[&Vec::new()].has_index);
    assert_eq!(contents.files.len(), 1 + 30 + 60);
}
