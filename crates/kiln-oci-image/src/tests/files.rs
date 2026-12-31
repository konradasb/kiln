//! Files of all types, with all their properties.

use super::*;
use crate::{TreeError, VolumeError};

#[test]
fn an_image_without_layers_has_an_empty_root_directory() {
    let files = convert(&[]).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[""].permissions, 0o755);
}

#[test]
fn files_have_their_properties() {
    let header = Header {
        path: b"./bin/program",
        permissions: 0o6755,
        user: 100_000,
        group: 4_000_000_000,
        modified: (1_700_000_000, 123_456_789),
        attributes: &[
            ("security.capability", &[1, 0, 0, 2, 0, 4, 0, 0]),
            ("user.name", b""),
        ],
        ..Header::default()
    };
    let old = Header {
        path: b"old",
        modified: (-2, 500_000_000),
        ..Header::default()
    };
    let files = convert(&[layer(&[(header, b"content"), (old, b"")])]).unwrap();
    let program = &files["bin/program"];
    assert_eq!(content(program), b"content");
    assert_eq!(program.permissions, 0o6755);
    assert_eq!((program.user, program.group), (100_000, 4_000_000_000));
    assert_eq!(program.modified, (1_700_000_000, 123_456_789));
    let attributes = [
        (
            b"security.capability".to_vec(),
            vec![1, 0, 0, 2, 0, 4, 0, 0],
        ),
        (b"user.name".to_vec(), vec![]),
    ];
    assert_eq!(program.attributes, attributes.into());
    assert_eq!(files["old"].modified, (-2, 500_000_000));
    // No layer contains the directory itself.
    assert_eq!(files["bin"].permissions, 0o755);
}

#[test]
fn the_root_directory_has_the_properties_of_its_entry() {
    let root = Header {
        path: b"./",
        kind: b'5',
        permissions: 0o700,
        user: 5,
        ..Header::default()
    };
    let files = convert(&[layer(&[(root, b""), file("file", "")])]).unwrap();
    assert_eq!((files[""].permissions, files[""].user), (0o700, 5));
    let error = file_error(&[layer(&[file("/", "")])]);
    assert!(matches!(error, FileError::Tree(TreeError::Root)));
}

#[test]
fn special_files_are_created() {
    let device = |path: &'static str, kind, device| {
        let header = Header {
            path: path.as_bytes(),
            kind,
            device,
            ..Header::default()
        };
        (header, &b""[..])
    };
    let long_target = "target/".repeat(100);
    let files = convert(&[layer(&[
        device("null", b'3', (1, 3)),
        device("disk", b'4', (259, 70_000)),
        special("pipe", b'6', ""),
        special("short", b'2', &long_target[..59]),
        special("long", b'2', &long_target[..60]),
        special("longer", b'2', &long_target),
    ])])
    .unwrap();
    assert_eq!(files["null"].kind, FoundKind::CharacterDevice(1, 3));
    assert_eq!(files["disk"].kind, FoundKind::BlockDevice(259, 70_000));
    assert_eq!(files["pipe"].kind, FoundKind::Pipe);
    for (name, length) in [("short", 59), ("long", 60), ("longer", 700)] {
        let target = long_target.as_bytes()[..length].to_vec();
        assert_eq!(files[name].kind, FoundKind::SymbolicLink(target), "{name}");
        assert_eq!(files[name].permissions, 0o777);
    }
}

#[test]
fn hard_links_share_an_inode() {
    let files = convert(&[layer(&[
        file("a/original", "content"),
        special("b", b'1', "./a/original"),
        special("c", b'1', "/b"),
        special("link", b'2', "a"),
        special("d", b'1', "link/original"),
        special("link-to-link", b'1', "link"),
    ])])
    .unwrap();
    let original = &files["a/original"];
    assert_eq!(original.links, 4);
    for name in ["b", "c", "d"] {
        assert_eq!(files[name].inode, original.inode);
    }
    assert_eq!(files["link-to-link"].inode, files["link"].inode);
}

#[test]
fn an_invalid_hard_link_is_refused() {
    for (target, expected) in [
        ("missing", TreeError::LinkTarget),
        ("missing/file", TreeError::LinkTarget),
        ("directory", TreeError::LinkToDirectory),
        ("/", TreeError::LinkToDirectory),
    ] {
        let layer = layer(&[directory("directory"), special("link", b'1', target)]);
        let error = file_error(&[layer]);
        assert!(matches!(error, FileError::Tree(error) if error == expected));
    }
}

#[test]
fn a_file_has_at_most_65000_names() {
    let names: Vec<_> = (1..=65_000).map(|number| number.to_string()).collect();
    let mut entries = vec![file("0", "")];
    entries.extend(names.iter().map(|name| special(name, b'1', "0")));
    let error = file_error(&[layer(&entries)]);
    assert!(matches!(error, FileError::Tree(TreeError::TooManyLinks)));
    entries.pop();
    assert_eq!(convert(&[layer(&entries)]).unwrap()["0"].links, 65_000);
}

#[test]
fn names_can_be_long() {
    let name = "n".repeat(255);
    let path = format!("{name}/{name}/{name}");
    let files = convert(&[layer(&[file(&path, "content")])]).unwrap();
    assert_eq!(content(&files[&path]), b"content");
    let error = file_error(&[layer(&[file(&"n".repeat(256), "")])]);
    assert!(matches!(error, FileError::Tree(TreeError::NameLength)));
    let error = file_error(&[layer(&[file(&"n/".repeat(2048), "")])]);
    assert!(matches!(error, FileError::Tree(TreeError::PathLength)));
}

#[test]
fn a_directory_can_have_many_files() {
    let names: Vec<_> = (0..5000)
        .map(|number| format!("directory/file-{number}"))
        .collect();
    let files: Vec<_> = names.iter().map(|name| file(name, "x")).collect();
    let found = convert(&[layer(&files)]).unwrap();
    assert_eq!(found.len(), 5002);
    assert!(found["directory"].size > 90_000);
}

#[test]
fn a_file_can_have_any_size() {
    for size in [1, 4095, 4096, 4097, 3_000_000] {
        let text: String = ('a'..='z').cycle().take(size).collect();
        let files = convert(&[layer(&[
            file("before", "1"),
            file("file", &text),
            file("after", "2"),
        ])]);
        let files = files.unwrap();
        assert!(content(&files["file"]) == text.as_bytes());
        assert_eq!(content(&files["after"]), b"2");
    }
}

#[test]
fn sparse_files_have_holes() {
    let mut writer = ArchiveWriter::default();
    let header = Header {
        path: b"sparse",
        ..Header::default()
    };
    // The first two parts share a block, and the third is after a hole of 3 TiB.
    let far = 3 << 40;
    writer.add_sparse(
        &header,
        far + 5000,
        &[(10, b"first"), (100, b"second"), (far, b"last")],
    );
    let files = convert(&[writer.finish()]).unwrap();
    let sparse = &files["sparse"];
    assert_eq!(sparse.size, far + 5000);
    let FoundKind::File(blocks) = &sparse.kind else {
        panic!("{sparse:?}");
    };
    assert_eq!(blocks.keys().copied().collect::<Vec<_>>(), [0, far / 4096]);
    assert_eq!(blocks[&0][10..15], *b"first");
    assert_eq!(blocks[&0][100..106], *b"second");
    assert_eq!(blocks[&(far / 4096)][..5], *b"last\0");
}

/// The Go library accepts this map too.
#[test]
fn a_sparse_file_can_have_an_empty_map() {
    let mut writer = ArchiveWriter::default();
    let records = Header {
        path: b"pax",
        kind: b'x',
        ..Header::default()
    };
    writer.add(
        &records,
        b"24 GNU.sparse.size=5000\n26 GNU.sparse.numblocks=0\n19 GNU.sparse.map=\n",
    );
    let (header, content) = file("hole", "");
    writer.add(&header, content);
    let files = convert(&[writer.finish()]).unwrap();
    assert_eq!(files["hole"].size, 5000);
    assert_eq!(files["hole"].kind, FoundKind::File([].into()));
}

/// GNU tar stores a placeholder in `path`, for programs without support for sparse files.
#[test]
fn a_sparse_file_has_its_own_name() {
    let mut writer = ArchiveWriter::default();
    let records = Header {
        path: b"pax",
        kind: b'x',
        ..Header::default()
    };
    writer.add(
        &records,
        b"24 GNU.sparse.size=5000\n19 GNU.sparse.map=\n24 GNU.sparse.name=hole\n\
          29 path=GNUSparseFile.1/hole\n",
    );
    let (header, content) = file("GNUSparseFile.1/hole", "");
    writer.add(&header, content);
    let files = convert(&[writer.finish()]).unwrap();
    assert_eq!(files["hole"].size, 5000);
    assert!(!files.contains_key("GNUSparseFile.1/hole"));
}

#[test]
fn a_file_with_many_extents_has_a_tree() {
    let segments: Vec<_> = (0..2000)
        .map(|number| (number * 8192, &b"part"[..]))
        .collect();
    let mut writer = ArchiveWriter::default();
    writer.add_sparse(&Header::default(), 2000 * 8192, &segments);
    let files = convert(&[writer.finish()]).unwrap();
    let FoundKind::File(blocks) = &files["file"].kind else {
        panic!("this is not a file");
    };
    assert_eq!(blocks.len(), 2000);
    assert!(blocks.values().all(|block| block.starts_with(b"part\0")));
}

#[test]
fn content_that_does_not_fit_is_refused() {
    let content = "x".repeat(200 << 20);
    let image = MemoryImage::new(&[layer(&[file("a", &content)])]);
    let error = image.convert(ByteSize::from_mib(128)).unwrap_err();
    // The archive itself is larger than the disk.
    assert!(
        error.to_string().contains("larger than the maximum size"),
        "{error}"
    );
    let content = "x".repeat(110 << 20);
    let first = layer(&[file("a", &content)]);
    let second = layer(&[file("b", &content)]);
    let image = MemoryImage::new(&[first, second]);
    let error = image.convert(ByteSize::from_mib(128)).unwrap_err();
    let ImageError::Layer {
        number: 2, source, ..
    } = error
    else {
        panic!("{error}");
    };
    let LayerError::File { source, .. } = source else {
        panic!("{source}");
    };
    assert!(matches!(source, FileError::Volume(VolumeError::Full)));
}

#[test]
fn a_device_number_that_linux_does_not_support_is_refused() {
    let header = Header {
        path: b"dev/large",
        kind: b'3',
        device: (4096, 1),
        ..Header::default()
    };
    let error = convert(&[layer(&[(header, b"")])]).unwrap_err().to_string();
    let expected = "cannot unpack `dev/large`: Linux does not support the device number 4096:1";
    assert!(error.contains(expected), "{error}");
}

/// Like the Go library and GNU tar, Kiln ignores the version of the format.
#[test]
fn a_long_path_has_its_start_in_another_field() {
    for (magic, path) in [
        (b"ustar\x0000", "start/end"),
        (b"ustar\0\0\0", "start/end"),
        // The field has another meaning in the format of GNU tar.
        (b"ustar  \0", "end"),
    ] {
        let mut archive = layer(&[file("end", "")]);
        archive[257..265].copy_from_slice(magic);
        archive[345..350].copy_from_slice(b"start");
        archive[148..156].fill(b' ');
        let sum: u32 = archive[..512].iter().map(|byte| u32::from(*byte)).sum();
        archive[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        assert_eq!(paths(&convert(&[archive]).unwrap()), [path]);
    }
}

/// The original format marks a directory only by the end of its path, which can be in an extended
/// header. The header itself then contains the first 100 bytes.
#[test]
fn an_old_entry_with_a_long_path_has_the_right_type() {
    let directory = format!("{}/", "d".repeat(120));
    let inside = format!("{directory}file");
    let file = format!("{}/file", "e".repeat(99));
    let old = |path| Header {
        path,
        kind: 0,
        ..Header::default()
    };
    let archive = layer(&[
        (old(directory.as_bytes()), b""),
        (old(inside.as_bytes()), b"inside"),
        (old(file.as_bytes()), b"content"),
    ]);
    let files = convert(&[archive]).unwrap();
    assert_eq!(content(&files[&inside]), b"inside");
    assert_eq!(content(&files[&file]), b"content");
}

/// Otherwise, the memory for one file would have no limit.
#[test]
fn a_pax_header_replaces_an_earlier_one() {
    let mut writer = ArchiveWriter::default();
    let records = Header {
        path: b"pax",
        kind: b'x',
        ..Header::default()
    };
    writer.add(&records, b"25 SCHILY.xattr.user.a=1\n10 path=a\n");
    writer.add(&records, b"25 SCHILY.xattr.user.b=2\n");
    let (header, content) = file("name", "content");
    writer.add(&header, content);
    let files = convert(&[writer.finish()]).unwrap();
    assert_eq!(paths(&files), ["name"]);
    let attributes = [(b"user.b".to_vec(), b"2".to_vec())].into();
    assert_eq!(files["name"].attributes, attributes);
}

#[test]
fn an_extended_header_has_a_maximum_size() {
    let long_path = Header {
        path: b"long",
        kind: b'L',
        ..Header::default()
    };
    let (header, content) = file("name", "content");
    let read = |size| {
        // The path ends at the first zero.
        let mut path = b"path\0".to_vec();
        path.resize(size, 0);
        let mut writer = ArchiveWriter::default();
        writer.add(&long_path, &path);
        writer.add(&header, content);
        convert(&[writer.finish()])
    };
    assert_eq!(paths(&read(1 << 20).unwrap()), ["path"]);
    let error = read((1 << 20) + 1).unwrap_err().to_string();
    assert!(error.contains("has more than 1048576 bytes"), "{error}");
}
