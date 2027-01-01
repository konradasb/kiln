//! Tests of VHD images.

use kiln_test_files::unlinked_file;

use super::*;
use crate::writer::{VhdBlock, VhdSettings, correct_vhd_checksums, write_vhd};
use crate::{ImageOutline, Unsupported};

/// The size of a block in most tests.
const BLOCK: usize = 4096;

/// The position of the header of a dynamic disk.
const HEADER: u64 = 512;

/// Returns the settings of a disk with `count` blocks.
fn disk(count: u64) -> VhdSettings {
    VhdSettings {
        size: count << 12,
        block_size: Some(4096),
    }
}

/// Returns a dynamic disk with these blocks, which are completely written.
fn image(count: u64, blocks: &[(u32, &[u8])]) -> File {
    let file = unlinked_file(b"");
    let blocks: Vec<_> = blocks
        .iter()
        .map(|(index, content)| VhdBlock {
            index: *index,
            written: &[],
            content,
        })
        .collect();
    write_vhd(&file, disk(count), &blocks).unwrap();
    file
}

/// Replaces bytes, and corrects the checksums.
fn modify(file: &File, position: u64, new: &[u8]) {
    file.write_all_at(new, position).unwrap();
    correct_vhd_checksums(file).unwrap();
}

/// Replaces bytes of the footer of a dynamic disk, and corrects the checksums.
fn modify_footer(file: &File, offset: u64, new: &[u8]) {
    let end = file.metadata().unwrap().len();
    modify(file, end - 512 + offset, new);
}

/// Returns the error of an image.
fn error(file: &File) -> FormatError {
    read_map(ImageFormat::Vhd, file, &[]).unwrap_err()
}

#[test]
fn a_fixed_disk_is_in_the_file() {
    let content = pattern(1, 3 * 512);
    let file = unlinked_file(b"");
    let settings = VhdSettings {
        size: 3 * 512,
        block_size: None,
    };
    let block = VhdBlock {
        index: 0,
        written: &[],
        content: &content,
    };
    write_vhd(&file, settings, &[block]).unwrap();
    let map = read_map(ImageFormat::Vhd, &file, &[]).unwrap();
    assert_eq!((map.sector_count(), map.starts.len()), (3, 1));
    assert!(content_of(ImageFormat::Vhd, &file, &[]) == content);
    let outline = ImageOutline::read(ImageFormat::Vhd, &file).unwrap();
    assert_eq!((outline.size.as_u64(), outline.cluster_size), (1536, None));
    assert_eq!(ImageFormat::suggested_by(&file), Some(ImageFormat::Vhd));

    // The guest could read the footer, or data beyond the end of the file.
    modify_footer(&file, 48, &2048_u64.to_be_bytes());
    let error = error(&file).to_string();
    assert!(error.contains("size of the disk is 0x800"), "{error}");
}

#[test]
fn a_dynamic_disk_contains_only_written_blocks() {
    let (first, second) = (pattern(1, BLOCK), pattern(2, BLOCK));
    let file = image(4, &[(3, &first), (1, &second)]);
    let zeros = vec![0; BLOCK];
    let expected = [&zeros, &second, &zeros, &first].map(Vec::as_slice);
    assert!(content_of(ImageFormat::Vhd, &file, &[]) == expected.concat());
    let outline = ImageOutline::read(ImageFormat::Vhd, &file).unwrap();
    assert_eq!(outline.cluster_size.unwrap().as_u64(), 4096);
}

#[test]
fn sectors_without_a_bit_contain_zeros() {
    let content = pattern(1, BLOCK);
    let block = VhdBlock {
        index: 0,
        written: &[0b1010_0001],
        content: &content,
    };
    let file = unlinked_file(b"");
    write_vhd(&file, disk(1), &[block]).unwrap();
    let mut expected = content.clone();
    for sector in [1, 3, 4, 5, 6] {
        expected[sector * 512..(sector + 1) * 512].fill(0);
    }
    assert!(content_of(ImageFormat::Vhd, &file, &[]) == expected);
}

#[test]
fn unsupported_vhd_images_are_named() {
    let file = image(1, &[]);
    modify_footer(&file, 60, &4_u32.to_be_bytes());
    let refused = error(&file);
    assert!(matches!(
        refused,
        FormatError::Unsupported(Unsupported::Differencing)
    ));
    modify_footer(&file, 60, &3_u32.to_be_bytes());
    modify_footer(&file, 12, &0x0002_0000_u32.to_be_bytes());
    let refused = error(&file);
    assert!(matches!(
        refused,
        FormatError::Unsupported(Unsupported::Version(0x0002_0000))
    ));
    let file = image(1, &[]);
    modify(&file, HEADER + 24, &0x0002_0000_u32.to_be_bytes());
    let refused = error(&file);
    assert!(matches!(
        refused,
        FormatError::Unsupported(Unsupported::Version(0x0002_0000))
    ));
    let refused = error(&unlinked_file(b"text"));
    assert_eq!(refused.to_string(), "the file is not a vhd image");
}

#[test]
fn invalid_vhd_images_are_refused() {
    let new = || image(2, &[(0, &[1; BLOCK])]);
    for (offset, bytes) in [
        // The disk type, a size that is not a multiple of a sector, and a size beyond the table.
        (60, &9_u32.to_be_bytes()[..]),
        (48, &8191_u64.to_be_bytes()),
        (48, &(3_u64 << 12).to_be_bytes()),
        // The position of the header.
        (16, &0_u64.to_be_bytes()),
    ] {
        let file = new();
        modify_footer(&file, offset, bytes);
        let error = error(&file);
        assert!(matches!(error, FormatError::InvalidField { .. }), "{error}");
    }
    let file = new();
    modify_footer(&file, 48, &(1_u64 << 60).to_be_bytes());
    assert!(matches!(error(&file), FormatError::TooLarge));
    // The maximum of 4 million blocks is only beyond the table of this image.
    modify_footer(&file, 48, &(4_u64 << 20 << 12).to_be_bytes());
    let refused = error(&file);
    assert!(
        matches!(refused, FormatError::InvalidField { .. }),
        "{refused}"
    );
    for size in [0_u32, 256, 5000, 512 << 20, 1 << 31] {
        let file = new();
        modify(&file, HEADER + 32, &size.to_be_bytes());
        let error = error(&file);
        assert!(matches!(error, FormatError::InvalidField { .. }), "{error}");
    }
    // The position of the table, and that of a block.
    for position in [u64::MAX, u64::MAX - 7, 1 << 40] {
        let file = new();
        modify(&file, HEADER + 16, &position.to_be_bytes());
        let error = error(&file);
        assert!(matches!(error, FormatError::BeyondEnd { .. }), "{error}");
    }
    let file = new();
    file.write_all_at(&0xffff_fffe_u32.to_be_bytes(), HEADER + 1024)
        .unwrap();
    assert!(matches!(error(&file), FormatError::BeyondEnd { .. }));
}

#[test]
fn a_damaged_vhd_image_is_noticed() {
    let file = image(1, &[]);
    file.write_all_at(&[1], HEADER + 100).unwrap();
    let damaged = error(&file);
    assert!(matches!(
        damaged,
        FormatError::WrongChecksum { part: "header" }
    ));
    let end = file.metadata().unwrap().len();
    file.write_all_at(&[1], end - 1).unwrap();
    let damaged = error(&file);
    assert!(matches!(
        damaged,
        FormatError::WrongChecksum { part: "footer" }
    ));
}
