//! Tests of VMDK images.

use kiln_test_files::unlinked_file;

use super::*;
use crate::writer::{VmdkGrain, VmdkSettings, vmdk_descriptor, write_vmdk_extent};
use crate::{BlockError, ImageOutline, Unsupported};

/// The size of a grain: 4 KiB.
const GRAIN: usize = 4096;

/// The line of the extent in an image with a single one.
const SPARSE: &str = "RW 32 SPARSE \"anything.vmdk\"";

/// Returns the settings of a sparse extent with four grains, which is a whole image.
fn whole(create_type: &str) -> VmdkSettings {
    VmdkSettings {
        sector_count: 32,
        grain_size: 8,
        is_compressed: create_type == "streamOptimized",
        descriptor: Some(vmdk_descriptor(create_type, &[SPARSE.to_owned()])),
    }
}

/// Returns a sparse extent with these grains.
fn extent(settings: &VmdkSettings, grains: &[(u64, Option<&[u8]>)]) -> File {
    let file = unlinked_file(b"");
    let grains: Vec<_> = grains
        .iter()
        .map(|(index, content)| VmdkGrain {
            index: *index,
            content: *content,
        })
        .collect();
    write_vmdk_extent(&file, settings, &grains).unwrap();
    file
}

/// Returns a file with a descriptor.
fn descriptor(create_type: &str, extents: &[&str]) -> File {
    let extents: Vec<_> = extents.iter().map(|line| (*line).to_owned()).collect();
    unlinked_file(vmdk_descriptor(create_type, &extents).as_bytes())
}

/// Returns the error of an image without other files.
fn error(file: &File) -> FormatError {
    read_map(ImageFormat::Vmdk, file, &[]).unwrap_err()
}

/// Returns the unsupported feature of an image without other files.
fn unsupported(file: &File) -> Unsupported {
    match error(file) {
        FormatError::Unsupported(feature) => feature,
        error => panic!("{error}"),
    }
}

#[test]
fn a_sparse_vmdk_image_contains_its_descriptor() {
    let (first, second) = (pattern(1, GRAIN), pattern(2, GRAIN));
    for create_type in ["monolithicSparse", "streamOptimized"] {
        let grains = [(3, Some(&*first)), (0, Some(&*second)), (1, None)];
        let file = extent(&whole(create_type), &grains);
        let zeros = vec![0; GRAIN];
        let expected = [&second, &zeros, &zeros, &first].map(Vec::as_slice);
        assert!(content_of(ImageFormat::Vmdk, &file, &[]) == expected.concat());
        let outline = ImageOutline::read(ImageFormat::Vmdk, &file).unwrap();
        assert_eq!(outline.size.as_u64(), 4 << 12);
        assert_eq!(outline.cluster_size.unwrap().as_u64(), 4096);
        assert_eq!(outline.references, Vec::<String>::new());
        assert_eq!(ImageFormat::suggested_by(&file), Some(ImageFormat::Vmdk));
    }
}

#[test]
fn a_vmdk_image_can_have_several_files() {
    let (flat, grain) = (pattern(1, 3 * 512), pattern(2, GRAIN));
    let flat_file = unlinked_file(&flat);
    let settings = VmdkSettings {
        descriptor: None,
        ..whole("")
    };
    let sparse_file = extent(&settings, &[(1, Some(&grain))]);
    let image = descriptor(
        "twoGbMaxExtentSparse",
        &[
            "RW 2 FLAT \"C=1/flat.vmdk\" 1",
            "RDONLY 3 ZERO",
            // The disk ends within the second grain of the extent.
            "RW 10 SPARSE \"sparse.vmdk\"",
        ],
    );
    let referenced = [("a/flat.vmdk", &flat_file), ("b/sparse.vmdk", &sparse_file)];
    let zeros = vec![0; 3 * 512 + GRAIN];
    let expected = [&flat[512..], &zeros, &grain[..1024]].concat();
    assert!(content_of(ImageFormat::Vmdk, &image, &referenced) == expected);
    let outline = ImageOutline::read(ImageFormat::Vmdk, &image).unwrap();
    assert_eq!(
        (outline.size.as_u64(), outline.cluster_size),
        (15 * 512, None)
    );
    assert_eq!(outline.references, ["C=1/flat.vmdk", "sparse.vmdk"]);
    assert_eq!(ImageFormat::suggested_by(&image), Some(ImageFormat::Vmdk));

    let refused = read_map(ImageFormat::Vmdk, &image, &referenced[..1]).unwrap_err();
    assert!(matches!(refused, FormatError::NotNamed { name } if name == "sparse.vmdk"));
    assert!(matches!(
        unsupported(&sparse_file),
        Unsupported::SingleExtent
    ));
}

#[test]
fn a_grain_table_can_be_missing() {
    let grain = pattern(1, GRAIN);
    // Each table describes 512 grains.
    let settings = VmdkSettings {
        sector_count: 3 * 512 * 8,
        ..whole("monolithicSparse")
    };
    let file = extent(&settings, &[(2 * 512, Some(&grain))]);
    // The directory is the last sector of the file.
    let directory = file.metadata().unwrap().len() - 512;
    file.write_all_at(&[0; 8], directory).unwrap();
    let mut expected = vec![0; 3 * 512 * GRAIN];
    expected[2 * 512 * GRAIN..][..GRAIN].copy_from_slice(&grain);
    assert!(content_of(ImageFormat::Vmdk, &file, &[]) == expected);
}

#[test]
fn a_flat_extent_must_be_complete() {
    let flat = unlinked_file(&[1; 1024]);
    for (line, is_valid) in [
        ("RW 2 FLAT \"flat\" 0", true),
        ("RW 2 VMFS \"flat\"", true),
        ("RW 3 FLAT \"flat\" 0", false),
        ("RW 1 FLAT \"flat\" 2", false),
        ("RW 1 FLAT \"flat\" 18446744073709551615", false),
        ("RW 18446744073709551615 FLAT \"flat\" 0", false),
    ] {
        let image = descriptor("monolithicFlat", &[line]);
        let map = read_map(ImageFormat::Vmdk, &image, &[("flat", &flat)]);
        assert_eq!(map.is_ok(), is_valid, "{line}");
    }
    let huge = "RW 18446744073709551615 ZERO";
    for lines in [&[huge][..], &[huge, huge]] {
        let image = descriptor("monolithicFlat", lines);
        assert!(matches!(error(&image), FormatError::TooLarge));
        ImageOutline::read(ImageFormat::Vmdk, &image).unwrap_err();
    }
}

#[test]
fn unsupported_vmdk_images_are_named() {
    let delta = vmdk_descriptor("monolithicSparse", &[]).replace("ffffffff", "0badcafe");
    let feature = unsupported(&unlinked_file(delta.as_bytes()));
    assert_eq!(feature, Unsupported::Differencing);
    let feature = unsupported(&descriptor("fullDevice", &["RW 8 FLAT \"/dev/sda\" 0"]));
    assert_eq!(feature, Unsupported::ImageType("fullDevice".to_owned()));
    let feature = unsupported(&descriptor("vmfs", &["RW 8 VMFSSPARSE \"delta\""]));
    assert_eq!(feature, Unsupported::ExtentType("VMFSSPARSE".to_owned()));
    // The fields of the header: version, flags, state and compression method.
    for (position, byte, expected) in [
        (4, 4, Unsupported::Version(4)),
        (11, 1, Unsupported::UnknownFeatures(1 << 24)),
        (72, 1, Unsupported::UncleanShutdown),
        (77, 2, Unsupported::Compression(2)),
    ] {
        let file = extent(&whole("monolithicSparse"), &[]);
        file.write_all_at(&[byte], position).unwrap();
        assert_eq!(unsupported(&file), expected);
    }
    for text in ["text", "# Disk Labels, a longer text"] {
        let refused = error(&unlinked_file(text.as_bytes()));
        assert_eq!(refused.to_string(), "the file is not a vmdk image");
    }
}

#[test]
fn invalid_vmdk_descriptors_are_refused() {
    for line in [
        "RW",
        "RW x ZERO",
        "RW -1 ZERO",
        "NOACCESS 1 ZERO",
        "RW 1 FLAT rest \"flat\" 0",
        "RW 1 FLAT \"flat\" x",
        "text",
    ] {
        let error = error(&descriptor("monolithicFlat", &[line]));
        assert!(matches!(error, FormatError::InvalidField { .. }), "{error}");
    }
    let mut large = vmdk_descriptor("monolithicFlat", &[]).into_bytes();
    large.resize(65 << 10, b' ');
    let refused = error(&unlinked_file(&large));
    assert!(matches!(refused, FormatError::InvalidField { .. }));
    // A sparse extent cannot refer to other files.
    let lines = [SPARSE.to_owned(), "RW 1 FLAT \"/etc/shadow\" 0".to_owned()];
    let settings = VmdkSettings {
        descriptor: Some(vmdk_descriptor("monolithicSparse", &lines)),
        ..whole("monolithicSparse")
    };
    let refused = error(&extent(&settings, &[]));
    assert!(matches!(refused, FormatError::InvalidField { .. }));
}

#[test]
fn invalid_vmdk_extents_are_refused() {
    // The grain size, the length of a table, the line ends, and compression without its flags.
    for (position, bytes) in [
        (20, &[0][..]),
        (20, &[9]),
        (21, &[0x20]),
        (45, &[0]),
        (73, b"\r"),
        (77, &[1]),
    ] {
        let file = extent(&whole("monolithicSparse"), &[]);
        file.write_all_at(bytes, position).unwrap();
        let error = error(&file);
        assert!(matches!(error, FormatError::InvalidField { .. }), "{error}");
    }
    // The largest grain has 4096 sectors.
    let file = extent(&whole("monolithicSparse"), &[]);
    file.write_all_at(&4096_u32.to_le_bytes(), 20).unwrap();
    read_map(ImageFormat::Vmdk, &file, &[]).unwrap();
    // The positions of the descriptor, of the directory, of a table and of a grain.
    let content = pattern(1, GRAIN);
    let new = || extent(&whole("monolithicSparse"), &[(0, Some(&content))]);
    // The table follows the grain, and the directory follows the table.
    let (table, directory) = (17 * 512, 21 * 512);
    for (position, bytes) in [
        (34, &[1][..]),
        (62, &[1]),
        (directory + 3, &[1]),
        (table + 3, &[1]),
    ] {
        let file = new();
        read_map(ImageFormat::Vmdk, &file, &[]).unwrap();
        file.write_all_at(bytes, position).unwrap();
        let error = error(&file);
        assert!(matches!(error, FormatError::BeyondEnd { .. }), "{error}");
    }
    // The tables of a huge disk.
    let file = new();
    file.write_all_at(&(1_u64 << 54).to_le_bytes(), 12).unwrap();
    assert!(matches!(error(&file), FormatError::TooLarge));
    // 512 MiB of tables, which each describe 4096 sectors, are only beyond the end of the file.
    file.write_all_at(&(1_u64 << 30).to_le_bytes(), 12).unwrap();
    assert!(matches!(error(&file), FormatError::BeyondEnd { .. }));
    file.write_all_at(&((1_u64 << 30) + 1).to_le_bytes(), 12)
        .unwrap();
    assert!(matches!(error(&file), FormatError::TooLarge));
    // A flat file in place of a sparse one.
    let image = descriptor("twoGbMaxExtentSparse", &["RW 2 SPARSE \"flat\""]);
    let flat = unlinked_file(&[1; 1024]);
    let refused = read_map(ImageFormat::Vmdk, &image, &[("flat", &flat)]).unwrap_err();
    let FormatError::InReferencedFile { source, .. } = &refused else {
        panic!("{refused}");
    };
    assert_eq!(source.to_string(), "the file is not a vmdk image");
    // A stream without its footer.
    let file = extent(&whole("streamOptimized"), &[]);
    let size = file.metadata().unwrap().len();
    file.set_len(size - 512).unwrap();
    let refused = error(&file);
    assert!(matches!(refused, FormatError::InvalidField { .. }));
}

/// Deflate stores such data uncompressed, with a header for each block.
#[test]
fn a_vmdk_grain_can_be_larger_than_its_content() {
    let size = 2 << 20;
    let mut state = 1_u64;
    let content: Vec<u8> = (0..size / 8)
        .flat_map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()
        })
        .collect();
    let settings = VmdkSettings {
        sector_count: 2 * 4096,
        grain_size: 4096,
        ..whole("streamOptimized")
    };
    let file = extent(&settings, &[(0, Some(&content)), (1, Some(&content))]);
    let expected = [&*content, &content].concat();
    assert!(content_of(ImageFormat::Vmdk, &file, &[]) == expected);
}

#[test]
fn a_damaged_vmdk_grain_is_an_error() {
    let content = pattern(1, GRAIN);
    let start = 9 * 512;
    // The size in the marker, the zlib header and the compressed data.
    for position in [start + 9, start + 12, start + 40] {
        let file = extent(&whole("streamOptimized"), &[(0, Some(&content))]);
        let mut byte = [0];
        file.read_exact_at(&mut byte, position).unwrap();
        file.write_all_at(&[!byte[0]], position).unwrap();
        let map = read_map(ImageFormat::Vmdk, &file, &[]).unwrap();
        let error = converted(&map, &file, &[]).unwrap_err();
        assert!(matches!(
            error,
            ConversionError::Block(BlockError::Invalid { sector: 0 })
        ));
    }
}

/// The position of the flags in the header of an extent.
const FLAGS: u64 = 8;

/// Replaces the flags in a header at this position, without those in `removed`.
fn remove_flags(file: &File, header: u64, removed: u32) {
    let mut flags = [0; 4];
    file.read_exact_at(&mut flags, header + FLAGS).unwrap();
    let flags = u32::from_le_bytes(flags);
    assert_eq!(flags & removed, removed);
    let flags = (flags & !removed).to_le_bytes();
    file.write_all_at(&flags, header + FLAGS).unwrap();
}

#[test]
fn a_vmdk_entry_means_zeros_only_with_the_flag_for_it() {
    let file = extent(&whole("monolithicSparse"), &[(0, None)]);
    let zeros = vec![0; 4 * GRAIN];
    assert!(content_of(ImageFormat::Vmdk, &file, &[]) == zeros);
    // Without the flag, the entry 1 is the position of a grain: the sector behind the header.
    remove_flags(&file, 0, 1 << 2);
    let mut expected = zeros;
    file.read_exact_at(&mut expected[..GRAIN], 512).unwrap();
    assert!(expected.iter().any(|byte| *byte != 0));
    assert!(content_of(ImageFormat::Vmdk, &file, &[]) == expected);
}

#[test]
fn vmdk_line_ends_matter_only_with_their_flag() {
    let file = extent(&whole("monolithicSparse"), &[]);
    file.write_all_at(b"\r", 73).unwrap();
    assert!(matches!(error(&file), FormatError::InvalidField { .. }));
    remove_flags(&file, 0, 1);
    read_map(ImageFormat::Vmdk, &file, &[]).unwrap();
}

/// The size of such a grain is not known.
#[test]
fn a_compressed_vmdk_image_needs_markers() {
    let content = pattern(1, GRAIN);
    let file = extent(&whole("streamOptimized"), &[(0, Some(&content))]);
    read_map(ImageFormat::Vmdk, &file, &[]).unwrap();
    // The footer replaces the header.
    let footer = file.metadata().unwrap().len() - 1024;
    remove_flags(&file, footer, 1 << 17);
    assert!(matches!(error(&file), FormatError::InvalidField { .. }));
}

#[test]
fn a_file_without_a_whole_header_is_no_vmdk_image() {
    let mut content = b"KDMV".to_vec();
    let short = unlinked_file(&content);
    assert_eq!(ImageFormat::suggested_by(&short), None);
    assert_eq!(error(&short).to_string(), "the file is not a vmdk image");
    content.resize(512, 0);
    let whole = unlinked_file(&content);
    assert_eq!(ImageFormat::suggested_by(&whole), Some(ImageFormat::Vmdk));
}

/// Returns the position of the first grain table. `header` is the position of the header or footer.
fn first_table(file: &File, header: u64) -> u64 {
    let (mut directory, mut table) = ([0; 8], [0; 4]);
    file.read_exact_at(&mut directory, header + 56).unwrap();
    let directory = u64::from_le_bytes(directory) * 512;
    file.read_exact_at(&mut table, directory).unwrap();
    u64::from(u32::from_le_bytes(table)) * 512
}

#[test]
fn vmdk_entries_behind_the_end_of_the_disk_are_ignored() {
    let content = pattern(1, GRAIN);
    let mut expected = content.clone();
    expected.resize(4 * GRAIN, 0);
    for create_type in ["monolithicSparse", "streamOptimized"] {
        let settings = whole(create_type);
        let file = extent(&settings, &[(0, Some(&content))]);
        let footer = file.metadata().unwrap().len() - 1024;
        let header = if settings.is_compressed { footer } else { 0 };
        // The disk has four grains, and this entry is the fifth.
        let unused = first_table(&file, header) + 4 * 4;
        file.write_all_at(&[0xff; 4], unused).unwrap();
        assert!(content_of(ImageFormat::Vmdk, &file, &[]) == expected);
    }
}
