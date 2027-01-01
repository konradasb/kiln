//! Tests of VHDX images.

use kiln_test_files::unlinked_file;

use super::*;
use crate::writer::{VhdxBlock, VhdxContent, VhdxSettings, correct_vhdx_checksums, write_vhdx};
use crate::{ImageOutline, Place, Unsupported};

/// The smallest size of a block, and the unit of all positions.
const MIB: usize = 1 << 20;

/// The position of the table of blocks in the images of the writer.
const TABLE: u64 = 3 << 20;

/// Returns the settings of a disk with `count` blocks.
fn disk(count: u64) -> VhdxSettings {
    VhdxSettings {
        size: count << 20,
        ..VhdxSettings::default()
    }
}

/// Returns an image with these settings and blocks.
fn image(settings: VhdxSettings, blocks: &[(u64, VhdxContent<'_>)]) -> File {
    let file = unlinked_file(b"");
    let blocks: Vec<_> = blocks
        .iter()
        .map(|(index, content)| VhdxBlock {
            index: *index,
            content: *content,
        })
        .collect();
    write_vhdx(&file, settings, &blocks).unwrap();
    file
}

/// Replaces bytes of both tables of regions, and corrects the checksums.
fn modify_regions(file: &File, offset: u64, new: &[u8]) {
    for position in [192 << 10, 256 << 10] {
        file.write_all_at(new, position + offset).unwrap();
    }
    correct_vhdx_checksums(file).unwrap();
}

/// Returns the error of an image.
fn error(file: &File) -> FormatError {
    read_map(ImageFormat::Vhdx, file, &[]).unwrap_err()
}

/// Checks that an image is refused because of the value of a field.
#[track_caller]
fn check_invalid(file: &File) {
    let error = error(file);
    assert!(matches!(error, FormatError::InvalidField { .. }), "{error}");
}

#[test]
fn a_vhdx_disk_contains_only_present_blocks() {
    let (first, second) = (pattern(1, MIB), pattern(2, MIB));
    let mut blocks = vec![
        (7, VhdxContent::Present(&first)),
        (1, VhdxContent::Present(&second)),
    ];
    // All these states mean that the block contains zeros.
    blocks.extend((0..4).map(|state| (u64::from(state) + 2, VhdxContent::State(state))));
    // The disk ends within its last block.
    let settings = VhdxSettings {
        size: (7 << 20) + 512,
        ..disk(0)
    };
    let file = image(settings, &blocks);
    let mut expected = vec![0; 7 * MIB + 512];
    expected[MIB..2 * MIB].copy_from_slice(&second);
    expected[7 * MIB..].copy_from_slice(&first[..512]);
    assert!(content_of(ImageFormat::Vhdx, &file, &[]) == expected);
    let outline = ImageOutline::read(ImageFormat::Vhdx, &file).unwrap();
    assert_eq!(outline.size.as_u64(), settings.size);
    assert_eq!(outline.cluster_size.unwrap().as_u64(), 1 << 20);
    assert_eq!(ImageFormat::suggested_by(&file), Some(ImageFormat::Vhdx));
}

#[test]
fn a_vhdx_disk_can_exceed_4_gib() {
    // The table has an entry for bitmaps after the blocks of each 4 GiB.
    for (block_size, per_chunk) in [(1_u32 << 20, 4096), (256 << 20, 16)] {
        let settings = VhdxSettings {
            size: 9 << 30,
            block_size,
            ..disk(0)
        };
        let content = pattern(1, 512);
        let present = VhdxContent::Present(&content);
        let last = settings.size / u64::from(block_size) - 1;
        let indexes = [per_chunk - 1, per_chunk, last];
        let blocks = indexes.map(|index| (index, present));
        let file = image(settings, &blocks);
        // The last block in the file has only its first sector.
        file.set_len(file.metadata().unwrap().len() + u64::from(block_size))
            .unwrap();
        let map = read_map(ImageFormat::Vhdx, &file, &[]).unwrap();
        let sectors = u64::from(block_size) / 512;
        for index in indexes {
            let first = index * sectors;
            let Place::File { file: 0, position } = map.run(first..first + 1).place else {
                panic!("block {index} is not in the file");
            };
            let mut read = vec![0; 512];
            file.read_exact_at(&mut read, position).unwrap();
            assert!(read == content);
        }
        assert_eq!(map.run(0..1).place, Place::Zeros);
    }
}

#[test]
fn unsupported_vhdx_images_are_named() {
    for (settings, expected) in [
        (
            VhdxSettings {
                has_parent: true,
                ..disk(1)
            },
            Unsupported::Differencing,
        ),
        (
            VhdxSettings {
                has_log: true,
                ..disk(1)
            },
            Unsupported::UsedLog,
        ),
        (
            VhdxSettings {
                sector_size: 4096,
                ..disk(1)
            },
            Unsupported::SectorSize(4096),
        ),
    ] {
        let error = error(&image(settings, &[]));
        let FormatError::Unsupported(found) = &error else {
            panic!("{error}");
        };
        assert_eq!(*found, expected);
    }
    let file = image(disk(1), &[]);
    // The version in both headers.
    for position in [64 << 10, 128 << 10] {
        file.write_all_at(&[2], position + 66).unwrap();
    }
    correct_vhdx_checksums(&file).unwrap();
    let refused = error(&file);
    assert!(matches!(
        refused,
        FormatError::Unsupported(Unsupported::Version(2))
    ));
    // An unknown region, and an unknown metadata item, that a reader must know.
    let file = image(disk(1), &[]);
    modify_regions(&file, 8, &[3]);
    modify_regions(&file, 16 + 2 * 32, &[7; 32]);
    assert!(error(&file).to_string().contains("unknown region"));
    // The region is not necessary without the flag.
    modify_regions(&file, 16 + 2 * 32 + 28, &[0; 4]);
    read_map(ImageFormat::Vhdx, &file, &[]).unwrap();
    let file = image(disk(1), &[]);
    let count_position = (2 << 20) + 10;
    file.write_all_at(&[4], count_position).unwrap();
    let entry = [[7; 16].as_slice(), &[0; 8], &[4, 0, 0, 0, 0, 0, 0, 0]].concat();
    let entry_position = (2 << 20) + 32 + 3 * 32;
    file.write_all_at(&entry, entry_position).unwrap();
    assert!(error(&file).to_string().contains("unknown metadata item"));
    // The item is not necessary without the flag.
    file.write_all_at(&[0], entry_position + 24).unwrap();
    read_map(ImageFormat::Vhdx, &file, &[]).unwrap();
}

#[test]
fn invalid_vhdx_blocks_are_refused() {
    let content = pattern(1, MIB);
    let new = || image(disk(2), &[(0, VhdxContent::Present(&content))]);
    // States that only a differencing image has, or that do not exist.
    for state in [4_u64, 5, 7] {
        let file = new();
        file.write_all_at(&(4 << 20 | state).to_le_bytes(), TABLE)
            .unwrap();
        check_invalid(&file);
    }
    // The headers, the log, the metadata and the table itself.
    for position in [0_u64, 1, 2, 3] {
        let file = new();
        file.write_all_at(&(position << 20 | 6).to_le_bytes(), TABLE)
            .unwrap();
        check_invalid(&file);
    }
    for position in [5_u64, 1 << 43, u64::MAX >> 20] {
        let file = new();
        file.write_all_at(&(position << 20 | 6).to_le_bytes(), TABLE)
            .unwrap();
        let error = error(&file);
        assert!(matches!(error, FormatError::BeyondEnd { .. }), "{error}");
    }
}

#[test]
fn invalid_vhdx_properties_are_refused() {
    for block_size in [0, 512, 3 << 20, 512 << 20] {
        let file = image(disk(1), &[]);
        file.write_all_at(&u32::to_le_bytes(block_size), (2 << 20) + (64 << 10))
            .unwrap();
        check_invalid(&file);
    }
    for size in [1 << 20 | 1, 65 << 40, u64::MAX] {
        let file = image(disk(1), &[]);
        file.write_all_at(&size.to_le_bytes(), (2 << 20) + (64 << 10) + 8)
            .unwrap();
        check_invalid(&file);
    }
    let file = image(disk(1), &[]);
    file.write_all_at(&(64_u64 << 40).to_le_bytes(), (2 << 20) + (64 << 10) + 8)
        .unwrap();
    assert!(matches!(error(&file), FormatError::TooLarge));
}

/// After the entries of each 4096 blocks, the table has an entry for their bitmaps.
#[test]
fn the_table_of_a_vhdx_image_must_have_an_entry_for_each_block() {
    let error_with = |block_count: u64| {
        let file = image(disk(1), &[]);
        let size = (block_count << 20).to_le_bytes();
        file.write_all_at(&size, (2 << 20) + (64 << 10) + 8)
            .unwrap();
        read_map(ImageFormat::Vhdx, &file, &[]).err()
    };
    // The table of this image has 131072 entries.
    assert!(error_with(131_072 - 31).is_none());
    for block_count in [131_072 - 30, 4 << 20] {
        let error = error_with(block_count).unwrap();
        assert!(matches!(error, FormatError::InvalidField { .. }), "{error}");
    }
    let error = error_with((4 << 20) + 1).unwrap();
    assert!(matches!(error, FormatError::TooLarge), "{error}");
}

#[test]
fn invalid_vhdx_metadata_is_refused() {
    let metadata = 2 << 20;
    for (offset, bytes) in [
        // The signature, too many items, and too few.
        (0, &b"M"[..]),
        (10, &2048_u16.to_le_bytes()),
        (10, &0_u16.to_le_bytes()),
        // The position and the size of the first item.
        (32 + 16, &(1_u32 << 20).to_le_bytes()),
        (32 + 16, &u32::MAX.to_le_bytes()),
        (32 + 20, &7_u32.to_le_bytes()),
    ] {
        let file = image(disk(1), &[]);
        file.write_all_at(bytes, metadata + offset).unwrap();
        check_invalid(&file);
    }
    // An item can be at the end of the region, but not beyond it.
    let file = image(disk(1), &[]);
    let end = 1_u32 << 20;
    file.write_all_at(&disk(1).size.to_le_bytes(), metadata + u64::from(end) - 8)
        .unwrap();
    for (position, is_valid) in [(end - 8, true), (end - 7, false)] {
        let entry = metadata + 32 + 32 + 16;
        file.write_all_at(&position.to_le_bytes(), entry).unwrap();
        let map = read_map(ImageFormat::Vhdx, &file, &[]);
        assert_eq!(map.is_ok(), is_valid, "{position}");
    }
    // The largest table, whose other entries describe unknown items.
    let file = image(disk(1), &[]);
    let count = 2047_u16.to_le_bytes();
    file.write_all_at(&count, metadata + 10).unwrap();
    read_map(ImageFormat::Vhdx, &file, &[]).unwrap();
}

#[test]
fn a_vhdx_region_cannot_occur_twice() {
    let file = image(disk(1), &[]);
    let mut entry = [0; 32];
    file.read_exact_at(&mut entry, (192 << 10) + 16).unwrap();
    modify_regions(&file, 8, &[3]);
    modify_regions(&file, 16 + 2 * 32, &entry);
    check_invalid(&file);
}

#[test]
fn vhdx_regions_cannot_overlap() {
    // The position of the metadata, and of the table of blocks: the headers, the log, each other,
    // and a position without alignment.
    for (offset, position) in [(32, 0_u32), (32, 1), (32, 3), (64, 0), (64, 1), (64, 2)] {
        let file = image(disk(1), &[]);
        modify_regions(&file, offset, &(u64::from(position) << 20).to_le_bytes());
        check_invalid(&file);
    }
    let file = image(disk(1), &[]);
    modify_regions(&file, 64, &((3_u64 << 20) + 512).to_le_bytes());
    check_invalid(&file);
    // Too many regions, too few, and a table of blocks that is too small.
    for (offset, bytes) in [(8, [0xff, 0xff]), (8, [1, 0]), (72, [0, 0])] {
        let file = image(disk(1), &[]);
        modify_regions(&file, offset, &bytes);
        if offset == 72 {
            modify_regions(&file, offset + 2, &[0]);
        }
        check_invalid(&file);
    }
}

#[test]
fn vhdx_regions_can_be_adjacent_in_any_order() {
    let file = image(disk(1), &[]);
    // The writer places the metadata before the table, which has only zeros here.
    let mut metadata = vec![0; MIB];
    file.read_exact_at(&mut metadata, 2 << 20).unwrap();
    file.write_all_at(&metadata, 3 << 20).unwrap();
    file.write_all_at(&vec![0; MIB], 2 << 20).unwrap();
    modify_regions(&file, 32, &(3_u64 << 20).to_le_bytes());
    modify_regions(&file, 64, &(2_u64 << 20).to_le_bytes());
    assert!(content_of(ImageFormat::Vhdx, &file, &[]) == vec![0; MIB]);
}

/// Both headers are valid while a program uses an image. The older one can refer to a log that the
/// program has already applied.
#[test]
fn the_header_with_the_larger_number_is_current() {
    let positions = [64 << 10, 128 << 10];
    let used = VhdxSettings {
        has_log: true,
        ..disk(1)
    };
    let headers = |settings| {
        let file = image(settings, &[]);
        positions.map(|position| {
            let mut header = [0; 4096];
            file.read_exact_at(&mut header, position).unwrap();
            header
        })
    };
    let [old, new] = headers(disk(1));
    let [old_with_log, new_with_log] = headers(used);
    for (headers, has_log) in [
        ([&old_with_log, &new], false),
        ([&new, &old_with_log], false),
        ([&old, &new_with_log], true),
        ([&new_with_log, &old], true),
    ] {
        let file = image(disk(1), &[]);
        for (position, header) in positions.into_iter().zip(headers) {
            file.write_all_at(header, position).unwrap();
        }
        let error = read_map(ImageFormat::Vhdx, &file, &[]).err();
        let is_refused = matches!(error, Some(FormatError::Unsupported(Unsupported::UsedLog)));
        assert_eq!((is_refused, error.is_some()), (has_log, has_log));
    }
}

#[test]
fn one_of_two_headers_is_sufficient() {
    let file = image(disk(1), &[]);
    // The current header, and the first table of regions.
    for position in [(128 << 10) + 20, (192 << 10) + 40] {
        file.write_all_at(&[7], position).unwrap();
    }
    read_map(ImageFormat::Vhdx, &file, &[]).unwrap();
    file.write_all_at(&[7], (64 << 10) + 20).unwrap();
    let damaged = error(&file);
    assert!(matches!(
        damaged,
        FormatError::WrongChecksum { part: "header" }
    ));
    let refused = error(&unlinked_file(b"text"));
    assert_eq!(refused.to_string(), "the file is not a vhdx image");
}
