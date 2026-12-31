//! Checks of disks with `e2fsck`. The tests do nothing on a host without this program.

use std::fs::{self, File};
use std::process::{Command, Stdio};
use std::{env, process};

use super::directories::{directories_layer, write_equal_hashes};
use super::*;
use crate::verification::check_disk;
use crate::{Architecture, DiskSettings, Image, write_disk};

/// The names of the program. Homebrew does not put it into the search path.
const PROGRAMS: [&str; 3] = [
    "e2fsck",
    "/usr/sbin/e2fsck",
    "/opt/homebrew/opt/e2fsprogs/sbin/e2fsck",
];

/// Returns whether a program can be started.
fn is_installed(program: &str) -> bool {
    let mut command = Command::new(program);
    let command = command
        .arg("-V")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.status().is_ok()
}

/// Returns the properties of a file with a type.
fn header(path: &[u8], kind: u8) -> Header<'_> {
    Header {
        path,
        kind,
        ..Header::default()
    }
}

/// Returns layers with files of all types, and with many extents, files and attributes.
pub(super) fn varied_layers() -> [Vec<u8>; 2] {
    let mut writer = ArchiveWriter::default();
    let long = [b'v'; 3000];
    for number in 0..3000 {
        let path = format!("directory/{number}/{}", "name".repeat(number % 60 + 1));
        writer.add(
            &header(path.as_bytes(), b'0'),
            &path.as_bytes().repeat(number % 9),
        );
    }
    let attributes: &[(&str, &[u8])] = &[
        ("user.long", &long),
        ("user.short", b"value"),
        (
            "security.capability",
            &[1, 0, 0, 2, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ),
    ];
    let with_attributes = Header {
        attributes,
        modified: (4_000_000_000, 999_999_999),
        ..header(b"attributes", b'0')
    };
    writer.add(&with_attributes, b"content");
    let segments: Vec<_> = (0..2000)
        .map(|number| (number * 8192, &b"part"[..]))
        .collect();
    writer.add_sparse(&header(b"sparse", b'0'), 3 << 40, &segments);
    for (path, kind, target) in [
        ("hard", b'1', "sparse"),
        ("short-link", b'2', "target"),
        ("long-link", b'2', &"target/".repeat(200)),
        ("character", b'3', ""),
        ("block", b'4', ""),
        ("pipe", b'6', ""),
    ] {
        let header = Header {
            target: target.as_bytes(),
            device: (259, 70_000),
            ..header(path.as_bytes(), kind)
        };
        writer.add(&header, b"");
    }
    let upper = layer(&[
        file("directory/.wh.7", ""),
        file("directory/8/.wh..wh..opq", ""),
    ]);
    [writer.finish(), upper]
}

/// Creates a disk with a function, and checks it with `e2fsck`.
fn check_with_e2fsck(name: &str, write: impl Fn(&File)) {
    let Some(program) = PROGRAMS.into_iter().find(|program| is_installed(program)) else {
        println!("skipped, because `e2fsck` is not installed");
        return;
    };
    let path = env::temp_dir().join(format!("kiln-oci-image-{name}-{}", process::id()));
    write(&File::create(&path).unwrap());
    let output = Command::new(program)
        .arg("-fn")
        .arg(&path)
        .output()
        .unwrap();
    fs::remove_file(&path).unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");
    // A message about a problem would be another line.
    assert_eq!(text.lines().count(), 6, "{text}");
}

/// Converts layers to a disk with free space, and checks it with `e2fsck`.
fn check_layers_with_e2fsck(name: &str, layers: &[Vec<u8>], free_space: ByteSize) {
    let store = MemoryImage::new(layers);
    let image = Image::from_manifest(&store.manifest, &store, Architecture::HOST).unwrap();
    let settings = DiskSettings {
        free_space,
        max_size: ByteSize::from_gib(20),
    };
    check_with_e2fsck(name, |disk| {
        write_disk(&image, image.open_layers(&store).unwrap(), disk, settings).unwrap();
    });
}

#[test]
fn e2fsck_finds_no_error() {
    for free_space in [0, 100, 9000] {
        let free_space = ByteSize::from_mib(free_space);
        check_layers_with_e2fsck("varied", &varied_layers(), free_space);
    }
}

/// The upper layer replaces the file that fills the first block group. The disk has free blocks
/// there, and all metadata is in later groups.
#[test]
fn the_first_block_group_can_become_empty() {
    let mut writer = ArchiveWriter::default();
    let segments: Vec<_> = (0..33_000)
        .map(|number| (number * 8192, &b"part"[..]))
        .collect();
    writer.add_sparse(&header(b"large", b'0'), 1 << 30, &segments);
    let layers = [writer.finish(), layer(&[file("large", "small")])];
    let disk = MemoryImage::new(&layers).convert(ByteSize::from_gib(1));
    let _ = check_disk(&disk.unwrap());
    check_layers_with_e2fsck("empty-group", &layers, ByteSize::from_mib(100));
}

#[test]
fn e2fsck_finds_no_error_in_an_index() {
    let free_space = ByteSize::from_bytes(0);
    check_layers_with_e2fsck("directories", &[directories_layer()], free_space);
    check_with_e2fsck("equal-hashes", write_equal_hashes);
}
