//! Tests of qcow2 images.

use kiln_test_files::unlinked_file;
use kiln_units::ByteSize;

use super::*;
use crate::writer::{Cluster, Qcow2Settings, Qcow2Writer};
use crate::{Block, BlockCache, BlockError, ImageOutline, Place, Run, Unsupported};

/// The size of a cluster in most tests.
const CLUSTER: usize = 1 << 16;

/// Returns an image with these settings and clusters.
fn image(settings: Qcow2Settings, clusters: &[(u64, Cluster<'_>)]) -> File {
    let file = unlinked_file(b"");
    let mut writer = Qcow2Writer::new(&file, None, settings);
    for (index, cluster) in clusters {
        writer.write(*index, *cluster).unwrap();
    }
    writer.finish().unwrap();
    file
}

/// Returns settings with the defaults for a disk with `count` clusters.
fn disk(count: u64) -> Qcow2Settings {
    Qcow2Settings {
        size: count << 16,
        ..Qcow2Settings::default()
    }
}

/// Returns the settings of an image with a backing file.
fn on_backing(count: u64, name: &str, format: &str) -> Qcow2Settings {
    Qcow2Settings {
        backing: Some((name.to_owned(), format.to_owned())),
        ..disk(count)
    }
}

/// Returns the error of an image whose bytes at `position` are replaced.
fn error_with(settings: Qcow2Settings, position: u64, bytes: &[u8]) -> FormatError {
    let data = pattern(1, CLUSTER);
    let file = image(settings, &[(0, Cluster::Data(&data))]);
    file.write_all_at(bytes, position).unwrap();
    read_map(ImageFormat::Qcow2, &file, &[]).unwrap_err()
}

/// Returns the message of an error for an image without other files.
fn message(file: &File) -> String {
    let error = read_map(ImageFormat::Qcow2, file, &[]).unwrap_err();
    error.to_string()
}

#[test]
fn every_kind_of_cluster_is_read() {
    let (data, compressed) = (pattern(1, CLUSTER), pattern(2, CLUSTER));
    for uses_zstd in [false, true] {
        let settings = Qcow2Settings {
            uses_zstd,
            ..disk(5)
        };
        let clusters = [
            (3, Cluster::Data(&data)),
            (0, Cluster::Compressed(&compressed)),
            (1, Cluster::Zeros),
        ];
        let file = image(settings, &clusters);
        let zeros = vec![0; CLUSTER];
        let expected = [&compressed, &zeros, &zeros, &data, &zeros].map(Vec::as_slice);
        assert!(content_of(ImageFormat::Qcow2, &file, &[]) == expected.concat());
    }
}

/// A zstd frame consists of blocks of at most 128 KiB.
#[test]
fn a_compressed_cluster_can_have_many_blocks() {
    let content = pattern(1, 1 << 20);
    for uses_zstd in [false, true] {
        let settings = Qcow2Settings {
            uses_zstd,
            cluster_bits: 20,
            size: 1 << 20,
            ..Qcow2Settings::default()
        };
        let file = image(settings, &[(0, Cluster::Compressed(&content))]);
        assert!(content_of(ImageFormat::Qcow2, &file, &[]) == content);
    }
}

#[test]
fn a_preallocated_cluster_with_zeros_has_no_data() {
    let file = image(disk(1), &[(0, Cluster::Data(&pattern(1, CLUSTER)))]);
    // The entry contains the position of the cluster, and the flag for zeros.
    let level_2 = 2 << 16;
    file.write_all_at(&0x1_0001_u64.to_be_bytes(), level_2)
        .unwrap();
    assert!(content_of(ImageFormat::Qcow2, &file, &[]) == vec![0; CLUSTER]);
}

#[test]
fn adjacent_clusters_share_an_extent() {
    let data = pattern(1, CLUSTER);
    let clusters: Vec<_> = (0..100)
        .map(|index| (index, Cluster::Data(&data)))
        .collect();
    let map = read_map(ImageFormat::Qcow2, &image(disk(100), &clusters), &[]).unwrap();
    assert_eq!(map.starts.len(), 1);
    assert!(!map.has_blocks());
    let run = map.run(130..200);
    assert_eq!(run.end, 200);
    let position = (1 << 16) + 130 * 512;
    assert_eq!(run.place, Place::File { file: 0, position });
}

#[test]
fn missing_clusters_are_in_the_backing_file() {
    let (one, two) = (pattern(1, CLUSTER), pattern(2, CLUSTER));
    // The raw file is smaller than the disk above it, and its end is within a sector.
    let raw = unlinked_file(&pattern(3, 2 * CLUSTER + 700));
    let middle = image(
        on_backing(3, "base.img", "raw"),
        &[(0, Cluster::Compressed(&one))],
    );
    let top = image(
        on_backing(4, "../some/where/middle", "qcow2"),
        &[(1, Cluster::Data(&two))],
    );
    let files = [("/images/base.img", &raw), ("middle", &middle)];
    let mut expected = [
        one,
        two,
        pattern(3, 2 * CLUSTER + 700).split_off(2 * CLUSTER),
    ]
    .concat();
    expected.resize(4 * CLUSTER, 0);
    assert!(content_of(ImageFormat::Qcow2, &top, &files) == expected);
}

#[test]
fn zero_clusters_hide_the_backing_file() {
    let raw = unlinked_file(&pattern(3, 2 * CLUSTER));
    let top = image(on_backing(2, "raw", "raw"), &[(0, Cluster::Zeros)]);
    let content = content_of(ImageFormat::Qcow2, &top, &[("raw", &raw)]);
    assert!(content[..CLUSTER].iter().all(|byte| *byte == 0));
    assert!(content[CLUSTER..] == pattern(3, 2 * CLUSTER)[CLUSTER..]);
}

#[test]
fn a_backing_file_can_be_larger_than_the_disk() {
    let below = pattern(3, 5 * CLUSTER);
    let clusters: Vec<_> = below.chunks(CLUSTER).map(Cluster::Compressed).collect();
    let clusters: Vec<_> = (0..).zip(clusters).collect();
    let backing = image(disk(5), &clusters);
    // The disk ends within a compressed cluster.
    let settings = Qcow2Settings {
        size: (1 << 16) + 1024,
        ..on_backing(0, "below", "qcow2")
    };
    let content = content_of(
        ImageFormat::Qcow2,
        &image(settings, &[]),
        &[("below", &backing)],
    );
    assert!(content == below[..CLUSTER + 1024]);
}

#[test]
fn only_named_files_are_used() {
    let raw = unlinked_file(&pattern(3, CLUSTER));
    let secret = image(on_backing(1, "/etc/shadow", "raw"), &[]);
    let error = read_map(ImageFormat::Qcow2, &secret, &[]).unwrap_err();
    assert!(matches!(error, FormatError::NotNamed { .. }), "{error}");
    assert!(error.to_string().contains("`referenced_files`"), "{error}");
    let error = read_map(ImageFormat::Qcow2, &secret, &[("base", &raw)]).unwrap_err();
    assert!(matches!(error, FormatError::NotNamed { .. }), "{error}");
    // A file that the image does not need is probably a mistake.
    let files = [("shadow", &raw), ("base", &raw)];
    let error = read_map(ImageFormat::Qcow2, &secret, &files).unwrap_err();
    assert!(
        matches!(error, FormatError::NotReferenced { .. }),
        "{error}"
    );
    let files = [("a/shadow", &raw), ("b/shadow", &raw)];
    let error = read_map(ImageFormat::Qcow2, &secret, &files).unwrap_err();
    assert!(matches!(error, FormatError::SameName { .. }), "{error}");
}

#[test]
fn a_chain_cannot_contain_a_file_twice() {
    let own = image(on_backing(1, "own", "qcow2"), &[]);
    let error = read_map(ImageFormat::Qcow2, &own, &[("own", &own)]).unwrap_err();
    let FormatError::InReferencedFile { name, source } = &error else {
        panic!("{error}");
    };
    assert_eq!(name, "own");
    assert!(
        matches!(**source, FormatError::ReferencedTwice { .. }),
        "{error}"
    );
}

#[test]
fn the_format_of_a_backing_file_is_not_guessed() {
    let mut settings = on_backing(1, "base", "raw");
    let named = |settings| message(&image(settings, &[]));
    settings.backing = Some(("base".to_owned(), "vmdk".to_owned()));
    assert!(named(settings).contains("only `raw` and `qcow2`"));
    // The type of the extension is replaced by an unknown one.
    let file = image(on_backing(1, "base", "raw"), &[]);
    file.write_all_at(&[1, 2, 3, 4], 112).unwrap();
    assert!(message(&file).contains("qemu-img rebase"));
}

#[test]
fn clusters_can_be_in_another_file() {
    let (image, data) = (unlinked_file(b""), unlinked_file(b""));
    let settings = Qcow2Settings {
        data_file: Some("disk.data".to_owned()),
        ..disk(3)
    };
    let mut writer = Qcow2Writer::new(&image, Some(&data), settings);
    let (one, two) = (pattern(1, CLUSTER), pattern(2, CLUSTER));
    // The first cluster of the data file has the position 0.
    writer.write(2, Cluster::Data(&one)).unwrap();
    writer.write(0, Cluster::Data(&two)).unwrap();
    writer.finish().unwrap();
    let content = content_of(ImageFormat::Qcow2, &image, &[("disk.data", &data)]);
    assert!(content == [two, vec![0; CLUSTER], one].concat());
    let outline = ImageOutline::read(ImageFormat::Qcow2, &image).unwrap();
    assert_eq!(outline.references, ["disk.data"]);
    assert_eq!(outline.size, ByteSize::from_kib(192));
    assert_eq!(outline.cluster_size, Some(ByteSize::from_kib(64)));
    // A compressed cluster cannot be there.
    let entry = (1_u64 << 62).to_be_bytes();
    image.write_all_at(&entry, 1 << 16).unwrap();
    let error = read_map(ImageFormat::Qcow2, &image, &[("disk.data", &data)]).unwrap_err();
    assert!(matches!(error, FormatError::InvalidField { .. }), "{error}");
}

#[test]
fn subclusters_have_their_own_locations() {
    let below = unlinked_file(&pattern(3, CLUSTER));
    let own = pattern(1, CLUSTER);
    let settings = Qcow2Settings {
        has_subclusters: true,
        ..on_backing(1, "below", "raw")
    };
    let cluster = Cluster::Divided {
        content: &own,
        allocated: 0b0110,
        zeros: 0b1000,
    };
    let image = image(settings, &[(0, cluster)]);
    let mut expected = pattern(3, CLUSTER);
    expected[2048..6144].copy_from_slice(&own[2048..6144]);
    expected[6144..8192].fill(0);
    assert!(content_of(ImageFormat::Qcow2, &image, &[("below", &below)]) == expected);
}

#[test]
fn a_cluster_with_zero_subclusters_only_has_no_data() {
    let below = unlinked_file(&pattern(3, CLUSTER));
    let settings = Qcow2Settings {
        has_subclusters: true,
        ..on_backing(1, "below", "raw")
    };
    let cluster = Cluster::Divided {
        content: &[],
        allocated: 0,
        zeros: 0b0001,
    };
    let image = image(settings, &[(0, cluster)]);
    let mut expected = pattern(3, CLUSTER);
    expected[..2048].fill(0);
    assert!(content_of(ImageFormat::Qcow2, &image, &[("below", &below)]) == expected);
}

#[test]
fn invalid_subclusters_are_refused() {
    let content = pattern(1, CLUSTER);
    let settings = Qcow2Settings {
        has_subclusters: true,
        ..disk(1)
    };
    let cluster = Cluster::Divided {
        content: &content,
        allocated: 0b0110,
        zeros: 0b0100,
    };
    // A subcluster has data and contains zeros.
    let overlapping = image(settings, &[(0, cluster)]);
    assert!(message(&overlapping).contains("subcluster bitmap"));
}

#[test]
fn a_header_can_end_before_the_compression_method() {
    let file = image(disk(1), &[]);
    // The first extension follows directly. It is unknown and empty.
    let header_size = 104_u32.to_be_bytes();
    let extension = [[1; 4], [0; 4]].concat();
    file.write_all_at(&[&header_size[..], &extension].concat(), 100)
        .unwrap();
    assert!(content_of(ImageFormat::Qcow2, &file, &[]) == vec![0; CLUSTER]);
}

#[test]
fn a_backing_file_without_a_name_is_none() {
    let file = image(disk(1), &[]);
    file.write_all_at(&512_u64.to_be_bytes(), 8).unwrap();
    assert!(content_of(ImageFormat::Qcow2, &file, &[]) == vec![0; CLUSTER]);
}

#[test]
fn a_disk_can_be_empty() {
    let map = read_map(ImageFormat::Qcow2, &image(disk(0), &[]), &[]).unwrap();
    assert_eq!(map.sector_count(), 0);
    let zeros = Run {
        place: Place::Zeros,
        end: 8,
    };
    assert_eq!(map.run(0..8), zeros);
}

#[test]
fn a_file_can_end_within_its_last_cluster() {
    let data = pattern(1, CLUSTER);
    // The tables are before the clusters, as in images of QEMU.
    let mut settings = disk(1);
    settings.cluster_bits = 16;
    let file = image(settings, &[(0, Cluster::Data(&data))]);
    let position: u64 = 4 << 16;
    file.write_all_at(&position.to_be_bytes(), 2 << 16).unwrap();
    file.set_len(position + 1000).unwrap();
    file.write_all_at(&data[..1000], position).unwrap();
    let mut expected = data[..1000].to_vec();
    expected.resize(CLUSTER, 0);
    assert!(content_of(ImageFormat::Qcow2, &file, &[]) == expected);
    let map = read_map(ImageFormat::Qcow2, &file, &[]).unwrap();
    assert!(map.has_blocks());
    // Only the rest of a sector needs a block.
    file.set_len(position + 1024).unwrap();
    let map = read_map(ImageFormat::Qcow2, &file, &[]).unwrap();
    assert!(!map.has_blocks());
    // A whole cluster beyond the end indicates a truncated file.
    file.set_len(position).unwrap();
    assert!(message(&file).contains("truncated"));
}

#[test]
fn unsupported_features_are_named() {
    let bits = |bits: u64| error_with(disk(1), 72, &bits.to_be_bytes()).to_string();
    assert!(bits(1).contains("qemu-img check -r all"));
    assert!(bits(2).contains("marked as corrupt"));
    assert!(bits(1 << 5).contains("unknown features (bits 0x20)"));
    let encryption = error_with(disk(1), 32, &2_u32.to_be_bytes());
    assert!(matches!(
        encryption,
        FormatError::Unsupported(Unsupported::Encryption)
    ));
    let version = error_with(disk(1), 4, &4_u32.to_be_bytes()).to_string();
    assert!(version.contains("version 4"), "{version}");
    let zstd = Qcow2Settings {
        uses_zstd: true,
        ..disk(1)
    };
    let method = error_with(zstd, 104, &[2]).to_string();
    assert!(method.contains("compression method 2"), "{method}");
}

#[test]
fn another_format_is_an_error() {
    let raw = unlinked_file(&pattern(1, CLUSTER));
    assert_eq!(message(&raw), "the file is not a qcow2 image");
    assert_eq!(
        message(&unlinked_file(b"")),
        "the file is not a qcow2 image"
    );
    assert_eq!(ImageFormat::suggested_by(&raw), None);
    let qcow2 = image(disk(1), &[]);
    assert_eq!(ImageFormat::suggested_by(&qcow2), Some(ImageFormat::Qcow2));
    let error = read_map(ImageFormat::Vhd, &qcow2, &[]).unwrap_err();
    let expected = "the file is not a vhd image, but seems to be a qcow2 image";
    assert_eq!(error.to_string(), expected);
}

#[test]
fn invalid_headers_are_refused() {
    let invalid = |position, bytes: &[u8]| {
        let error = error_with(disk(1), position, bytes);
        assert!(matches!(error, FormatError::InvalidField { .. }), "{error}");
    };
    // The cluster size.
    invalid(20, &8_u32.to_be_bytes());
    invalid(20, &22_u32.to_be_bytes());
    // The size of the disk.
    invalid(24, &1000_u64.to_be_bytes());
    // A level 1 table that is smaller than the disk, or not aligned.
    invalid(36, &0_u32.to_be_bytes());
    invalid(40, &0x1_0001_u64.to_be_bytes());
    // The size of the header.
    invalid(100, &96_u32.to_be_bytes());
    invalid(100, &0x2_0000_u32.to_be_bytes());
    // A compression method without the feature.
    invalid(104, &[1]);
    // An extension that is longer than the cluster.
    invalid(112, &[1, 1, 1, 1, 0xff, 0xff, 0xff, 0xff]);
    // The name of the backing file.
    invalid(8, &[0, 0, 0, 0, 0, 0, 0xff, 0xff, 0, 0, 0, 0xff]);
    invalid(8, &[0xff; 12]);
    let with_name = |length| {
        let file = image(on_backing(1, &"a".repeat(length), "raw"), &[]);
        read_map(ImageFormat::Qcow2, &file, &[]).unwrap_err()
    };
    let error = with_name(1023);
    assert!(matches!(error, FormatError::NotNamed { .. }), "{error}");
    let error = with_name(1024);
    assert!(matches!(error, FormatError::InvalidField { .. }), "{error}");
    // The feature of a data file without its name.
    invalid(72, &4_u64.to_be_bytes());
    // Subclusters that are smaller than a sector.
    let settings = Qcow2Settings {
        cluster_bits: 13,
        has_subclusters: true,
        ..disk(1)
    };
    let error = read_map(ImageFormat::Qcow2, &image(settings, &[]), &[]).unwrap_err();
    assert!(matches!(error, FormatError::InvalidField { .. }), "{error}");
}

#[test]
fn invalid_tables_are_refused() {
    // The image consists of the header, the cluster, the level 2 table and the level 1 table.
    let (level_2, level_1) = (2 << 16, 3 << 16);
    let error = |position, entry: u64| error_with(disk(1), position, &entry.to_be_bytes());
    for (position, entry) in [
        (level_1, 0x2_0001),
        (level_1, 0x2_0200),
        (level_2, 0x1_0002),
        (level_2, 0x1_0200),
        (level_2, 1 << 60),
    ] {
        let error = error(position, entry);
        assert!(matches!(error, FormatError::InvalidField { .. }), "{error}");
    }
    for (position, entry) in [
        (level_1, 0x00ff_ffff_ffff_0000),
        (level_1, 0x4_0000),
        (level_2, 0x00ff_ffff_ffff_0000),
        (level_2, 0x4_0000),
        (level_2, 0x7fff_ffff_ffff_ffff),
    ] {
        let error = error(position, entry);
        assert!(matches!(error, FormatError::BeyondEnd { .. }), "{error}");
    }
    // Version 2 has no clusters with zeros.
    let old = Qcow2Settings {
        version: 2,
        ..disk(1)
    };
    let error = error_with(old, level_2, &1_u64.to_be_bytes());
    assert!(matches!(error, FormatError::InvalidField { .. }), "{error}");
    // A compressed cluster has no subclusters.
    let divided = Qcow2Settings {
        has_subclusters: true,
        ..disk(1)
    };
    let error = error_with(divided, level_2, &(1_u64 << 62).to_be_bytes());
    assert!(matches!(error, FormatError::InvalidField { .. }), "{error}");
}

#[test]
fn a_level_1_table_cannot_repeat_tables_without_a_limit() {
    // Each of 2 million entries names the same level 2 table.
    let settings = Qcow2Settings {
        size: 1 << 50,
        ..Qcow2Settings::default()
    };
    let file = image(settings, &[(0, Cluster::Zeros)]);
    let entries = (2_u64 << 16 >> 1).to_be_bytes().repeat(1 << 21);
    file.write_all_at(&entries, 2 << 16).unwrap();
    let error = read_map(ImageFormat::Qcow2, &file, &[]).unwrap_err();
    assert!(matches!(error, FormatError::TooLarge), "{error}");
    // A level 1 table with more than 4 million entries.
    let error = error_with(disk(1), 24, &(1_u64 << 60).to_be_bytes());
    assert!(matches!(error, FormatError::TooLarge), "{error}");
    // 4 million entries are only beyond the table of this image.
    let entries_size = 4_u64 << 20 << (16 + 16 - 3);
    let error = error_with(disk(1), 24, &entries_size.to_be_bytes());
    assert!(matches!(error, FormatError::InvalidField { .. }), "{error}");
}

/// Writes an image with `table_count` references to one level 2 table, in which clusters with zeros
/// and missing clusters alternate. Each reference adds 8192 extents.
fn fragmented(table_count: u64, backing: Option<(String, String)>) -> File {
    let settings = Qcow2Settings {
        backing,
        ..disk(table_count << 13)
    };
    let file = image(settings, &[(0, Cluster::Zeros)]);
    let (level_2, level_1) = (1 << 16, 2 << 16);
    let entries = [1_u64.to_be_bytes(), [0; 8]].concat().repeat(1 << 12);
    file.write_all_at(&entries, level_2).unwrap();
    let count = usize::try_from(table_count).unwrap();
    let references = level_2.to_be_bytes().repeat(count);
    file.write_all_at(&references, level_1).unwrap();
    file
}

#[test]
fn the_number_of_extents_is_limited() {
    read_map(ImageFormat::Qcow2, &fragmented(512, None), &[]).unwrap();
    let error = read_map(ImageFormat::Qcow2, &fragmented(513, None), &[]).unwrap_err();
    assert!(matches!(error, FormatError::TooLarge), "{error}");
    // Each image of a chain is within the limit, but not the sum.
    let below = fragmented(257, None);
    read_map(ImageFormat::Qcow2, &below, &[]).unwrap();
    let backing = Some(("below".to_owned(), "qcow2".to_owned()));
    let top = fragmented(257, backing);
    let error = read_map(ImageFormat::Qcow2, &top, &[("below", &below)]).unwrap_err();
    assert!(matches!(error, FormatError::TooLarge), "{error}");
}

#[test]
fn the_number_of_files_is_limited() {
    let file = unlinked_file(b"");
    let names: Vec<_> = (0..64).map(|number| number.to_string()).collect();
    let files: Vec<_> = names.iter().map(|name| (name.as_str(), &file)).collect();
    let image = image(disk(1), &[]);
    let error = read_map(ImageFormat::Qcow2, &image, &files).unwrap_err();
    assert!(matches!(error, FormatError::TooManyFiles), "{error}");
    let error = read_map(ImageFormat::Qcow2, &image, &files[1..]).unwrap_err();
    assert!(
        matches!(error, FormatError::NotReferenced { .. }),
        "{error}"
    );
}

#[test]
fn the_cache_drops_the_oldest_blocks() {
    let contents: Vec<_> = (0..40).map(|seed| pattern(seed, CLUSTER)).collect();
    let clusters: Vec<_> = (0..)
        .zip(contents.iter().map(|content| Cluster::Compressed(content)))
        .collect();
    let file = image(disk(40), &clusters);
    let map = read_map(ImageFormat::Qcow2, &file, &[]).unwrap();
    let mut cache = BlockCache::default();
    let read = |block: &Block, stored: &mut [u8]| {
        let count = file.read_at(stored, block.position())?;
        // The last block can end behind the end of the file.
        stored[count..].fill(0);
        Ok(())
    };
    for (index, expected) in contents.iter().enumerate() {
        assert!(cache.content(&map, index, read).unwrap() == expected);
        // The first block stays in use.
        assert!(cache.content(&map, 0, read).unwrap() == contents[0]);
    }
    // The limit is 32 blocks of this size.
    let kept: Vec<_> = (0..40).filter(|index| cache.contains(*index)).collect();
    assert_eq!(kept, [0].into_iter().chain(9..40).collect::<Vec<_>>());

    let failed = cache.content(&map, 1, |_, _| Err(std::io::ErrorKind::Other.into()));
    assert!(matches!(failed, Err(BlockError::Read { sector: 128, .. })));
    assert!(!cache.contains(1));
    assert!(cache.content(&map, 1, read).unwrap() == contents[1]);
}

/// An entry contains the position and the number of additional sectors, which are partly used.
#[test]
fn a_compressed_cluster_ends_at_the_end_of_a_sector() {
    let file = image(disk(1), &[(0, Cluster::Data(&pattern(1, CLUSTER)))]);
    // With clusters of 64 KiB, the position has 54 bits.
    for (position, additional, expected) in
        [(0x1_0000, 0, 512), (0x1_0005, 0, 507), (0x1_01ff, 3, 1537)]
    {
        let entry = 1 << 62 | additional << 54 | position;
        file.write_all_at(&u64::to_be_bytes(entry), 2 << 16)
            .unwrap();
        let map = read_map(ImageFormat::Qcow2, &file, &[]).unwrap();
        let block = map.block(0).unwrap();
        assert_eq!(
            (block.position(), block.stored_size()),
            (position, expected)
        );
    }
}

#[test]
fn a_damaged_compressed_cluster_is_an_error() {
    let data = pattern(1, CLUSTER);
    for uses_zstd in [false, true] {
        let settings = Qcow2Settings {
            uses_zstd,
            ..disk(1)
        };
        let file = image(settings, &[(0, Cluster::Compressed(&data))]);
        let map = read_map(ImageFormat::Qcow2, &file, &[]).unwrap();
        file.write_all_at(&[0xff; 600], 1 << 16).unwrap();
        let error = converted(&map, &file, &[]).unwrap_err();
        let is_invalid = matches!(
            error,
            ConversionError::Block(BlockError::Invalid { sector: 0 })
        );
        assert!(is_invalid, "{error}");
    }
}

#[test]
fn a_compressed_cluster_must_have_the_size_of_a_cluster() {
    let short = pattern(1, CLUSTER - 512);
    for uses_zstd in [false, true] {
        let settings = Qcow2Settings {
            uses_zstd,
            ..disk(1)
        };
        let file = image(settings, &[(0, Cluster::Compressed(&short))]);
        let map = read_map(ImageFormat::Qcow2, &file, &[]).unwrap();
        converted(&map, &file, &[]).unwrap_err();
    }
}

/// APFS allocates small gaps in a file.
#[cfg(target_os = "linux")]
#[test]
fn a_converted_image_has_holes_for_zeros() {
    use std::os::unix::fs::MetadataExt;

    let size: u32 = 4 << 20;
    let mut data = vec![0; usize::try_from(size).unwrap()];
    data[5000] = 1;
    let settings = Qcow2Settings {
        cluster_bits: 21,
        ..disk(64)
    };
    let (first, second) = data.split_at(2 << 20);
    let clusters = [(0, Cluster::Data(first)), (1, Cluster::Compressed(second))];
    let file = image(settings, &clusters);
    let map = read_map(ImageFormat::Qcow2, &file, &[]).unwrap();
    let raw = unlinked_file(b"");
    convert_to_raw(&map, &[&file], &raw, || true).unwrap();
    let metadata = raw.metadata().unwrap();
    assert_eq!(metadata.len(), size.into());
    // The file system can allocate more than the piece of 4 KiB with data.
    assert!(
        metadata.blocks() * 512 <= 128 << 10,
        "{}",
        metadata.blocks()
    );
}

#[test]
fn a_conversion_can_be_interrupted() {
    let data = pattern(1, CLUSTER);
    let file = image(disk(1), &[(0, Cluster::Data(&data))]);
    let map = read_map(ImageFormat::Qcow2, &file, &[]).unwrap();
    let error = convert_to_raw(&map, &[&file], &unlinked_file(b""), || false).unwrap_err();
    assert!(matches!(error, ConversionError::Interrupted));
}
