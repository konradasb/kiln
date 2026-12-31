//! Tests that the disks stay the same.

use super::compression::{gzip_with_level, text_layer, zstd};
use super::images::Directory;
use super::reference_tools::varied_layers;
use super::*;
use crate::verification::{MemoryDisk, docker_archive};
use crate::{Digest, DiskSettings, FORMAT_VERSION, Selection, write_disk};

/// A name for a test, and a function that compresses a layer.
type Compression = (&'static str, fn(&[u8]) -> Vec<u8>);

/// Returns the digest of a disk.
fn digest_of_disk(disk: &MemoryDisk) -> String {
    let mut content = disk.size().to_le_bytes().to_vec();
    for (number, block) in disk.content() {
        content.extend(number.to_le_bytes());
        content.extend(block);
    }
    Digest::of(&content).to_string()
}

/// The store of converted images identifies a disk by the digest of its image and by the version of
/// the format. If this test fails because the disks have changed, increment the version. A change
/// of the test image also changes the disk, because its identifier comes from the digest of the
/// manifest.
#[test]
fn the_same_version_always_gives_the_same_disk() {
    // The architecture of the host would change the digest of the image, and so the disk.
    let image = MemoryImage::for_architecture("", &varied_layers());
    let disk = image.convert(ByteSize::from_gib(1)).unwrap();
    let actual = (FORMAT_VERSION, digest_of_disk(&disk));
    let expected = "sha256:6c25b7526710e52f1062bb342cc18f2e8e5bd2edfb19018894da7f1b67b7e26d";
    assert_eq!(actual, (3, expected.to_owned()));
}

/// An archive of `docker save` identifies its layers by their content without compression. Their
/// compression therefore changes neither the digest of the image nor the disk.
#[test]
fn the_compression_of_a_layer_does_not_change_the_disk() {
    let compressions: [Compression; 7] = [
        ("stored", |layer| gzip_with_level(layer, 0)),
        ("fast", |layer| gzip_with_level(layer, 1)),
        ("default", |layer| gzip_with_level(layer, 6)),
        ("best", |layer| gzip_with_level(layer, 10)),
        ("large members", |layer| members(layer, 300_000)),
        ("small members", |layer| members(layer, 700)),
        ("zstd", zstd),
    ];
    let varied = varied_layers();
    let text = [text_layer()];
    for layers in [&varied[..], &varied[..1], &text] {
        let digests: Vec<_> = layers.iter().map(|layer| Digest::of(layer)).collect();
        let expected = digest_of_archive(layers, &digests);
        for (name, compress) in compressions {
            let compressed: Vec<_> = layers.iter().map(|layer| compress(layer)).collect();
            let actual = digest_of_archive(&compressed, &digests);
            assert_eq!(actual, expected, "{name}");
        }
    }
}

/// Converts an archive of `docker save`, and returns the digest of the disk. `digests` identify the
/// layers without compression.
fn digest_of_archive(layers: &[Vec<u8>], digests: &[Digest]) -> String {
    let directory = Directory::new();
    let archive = directory.archive(&docker_archive("name", layers, digests));
    let archive = archive.unwrap();
    let image = archive.image(&Selection::default()).unwrap();
    let disk = MemoryDisk::default();
    let settings = DiskSettings {
        free_space: ByteSize::from_bytes(0),
        max_size: MAX_SIZE,
    };
    let layers = image.open_layers(&archive).unwrap();
    write_disk(&image, layers, &disk, settings).unwrap();
    digest_of_disk(&disk)
}

/// Returns a layer as a sequence of gzip members, each with `size` bytes of content.
fn members(layer: &[u8], size: usize) -> Vec<u8> {
    let members = layer.chunks(size).map(|part| gzip_with_level(part, 6));
    members.collect::<Vec<_>>().concat()
}
