//! Compressed layers.

use miniz_oxide::deflate::compress_to_vec;
use ruzstd::encoding::CompressionLevel;

use super::*;
use crate::limits::MAX_ZSTD_WINDOW;

/// Returns a gzip member with an ordinary header. Level 0 does not compress the content.
pub(super) fn gzip_with_level(content: &[u8], level: u8) -> Vec<u8> {
    member(content, &compress_to_vec(content, level), 0, b"")
}

/// Returns a gzip member. `flags` and `fields` are parts of its header.
fn gzip(content: &[u8], flags: u8, fields: &[u8]) -> Vec<u8> {
    member(content, &compress_to_vec(content, 6), flags, fields)
}

/// Returns a gzip member with compressed data.
fn member(content: &[u8], data: &[u8], flags: u8, fields: &[u8]) -> Vec<u8> {
    let mut member = vec![0x1f, 0x8b, 8, flags, 0, 0, 0, 0, 0, 3];
    member.extend_from_slice(fields);
    member.extend_from_slice(data);
    member.extend(crc32fast::hash(content).to_le_bytes());
    member.extend(u32::try_from(content.len()).unwrap().to_le_bytes());
    member
}

/// Returns a zstd frame.
pub(super) fn zstd(content: &[u8]) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(content, CompressionLevel::Fastest)
}

/// Returns a layer with 1 MiB of text that repeats after various distances.
pub(super) fn text_layer() -> Vec<u8> {
    archive().1
}

/// Returns an archive with 1 MiB of text that repeats after various distances.
fn archive() -> (String, Vec<u8>) {
    let words = (0..200_000_u32).map(|number| format!("{} ", number.wrapping_mul(number) % 9973));
    let text = words.collect::<String>();
    let archive = layer(&[file("text", &text)]);
    (text, archive)
}

/// Checks that a compressed layer has the right content.
fn check(text: &str, layer: Vec<u8>) {
    let files = convert(&[layer]).unwrap();
    assert!(content(&files["text"]) == text.as_bytes());
}

/// Returns the message for an invalid layer.
fn error(layer: &[u8]) -> String {
    let layer = layer.to_vec();
    convert(&[layer]).unwrap_err().to_string()
}

#[test]
fn a_layer_can_be_compressed_with_gzip() {
    let (text, archive) = archive();
    check(&text, gzip(&archive, 0, b""));
    // Additional fields, a name, a comment, and a checksum of the header.
    check(
        &text,
        gzip(&archive, 0b1_1110, b"\x03\0abcname\0comment\0\0\0"),
    );
}

#[test]
fn a_gzip_layer_can_have_several_members() {
    let (text, archive) = archive();
    let members = archive.chunks(100_000).map(|part| gzip(part, 0, b""));
    let members = members.chain([gzip(b"", 0, b"")]);
    check(&text, members.collect::<Vec<_>>().concat());
}

#[test]
fn a_layer_can_be_compressed_with_zstd() {
    let (text, archive) = archive();
    check(&text, zstd(&archive));
    let skipped = [&[0x5a, 0x2a, 0x4d, 0x18, 3, 0, 0, 0][..], b"abc"].concat();
    let (first, second) = archive.split_at(70_000);
    let frames = [
        skipped.clone(),
        zstd(first),
        skipped.clone(),
        zstd(second),
        skipped,
    ];
    check(&text, frames.concat());
}

#[test]
fn damaged_data_is_refused() {
    let (_, archive) = archive();
    let valid = gzip(&archive, 0, b"");
    let end = valid.len();
    for (position, expected) in [
        (3, "invalid gzip header"),
        (end - 1, "wrong checksum"),
        (end - 5, "wrong checksum"),
    ] {
        let mut damaged = valid.clone();
        damaged[position] ^= 0xff;
        let message = error(&damaged);
        assert!(message.contains(expected), "{message}");
    }
    for length in [5, 1000, end - 3] {
        error(&valid[..length]);
    }
    let zstd = zstd(&archive);
    error(&zstd[..zstd.len() / 2]);
    error(&[&valid[..], b"garbage"].concat());
}

#[test]
fn a_zstd_window_has_a_limit() {
    // A frame header with a window of 2 GiB.
    let exponent = 21_u8;
    assert!(1_u64 << (10 + exponent) > MAX_ZSTD_WINDOW);
    let message = error(&[0x28, 0xb5, 0x2f, 0xfd, 0, exponent << 3, 1, 0, 0]);
    assert!(message.contains("invalid zstd data"), "{message}");
}

#[test]
fn a_layer_cannot_expand_without_limit() {
    let mut writer = ArchiveWriter::default();
    writer.add(&Header::default(), b"");
    // Zeros after the end of the archive.
    let mut archive = writer.finish();
    archive.resize(300 << 20, 0);
    let bomb = MemoryImage::new(&[gzip(&archive, 0, b"")]);
    let message = bomb
        .convert(ByteSize::from_mib(256))
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("larger than the maximum size"),
        "{message}"
    );
}
