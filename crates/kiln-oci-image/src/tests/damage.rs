//! Archives with random damage. Each is refused, or gives a correct disk.

use proptest::collection::vec;
use proptest::prelude::*;

use super::*;

/// Returns a layer with files of most types.
fn varied_layer() -> Vec<u8> {
    let mut writer = ArchiveWriter::default();
    let long_name = "name/".repeat(40);
    for (header, content) in [
        directory("a"),
        file("a/b", "content"),
        file(&long_name, "content"),
        special("a/link", b'2', "../a"),
        special("a/link/c", b'1', "a/b"),
        special("device", b'3', ""),
        file("a/.wh.d", ""),
    ] {
        writer.add(&header, content);
    }
    let with_attributes = Header {
        attributes: &[
            ("user.a", b"value"),
            ("system.posix_acl_access", b"\x02\0\0\0"),
        ],
        modified: (-5, 7),
        ..Header::default()
    };
    writer.add(&with_attributes, &[b'x'; 5000]);
    writer.add_sparse(
        &Header::default(),
        100_000,
        &[(5000, b"first"), (90_000, b"last")],
    );
    writer.finish()
}

proptest! {
    #[test]
    fn a_damaged_archive_does_not_give_a_damaged_disk(
        changes in vec((any::<prop::sample::Index>(), vec(any::<u8>(), 1..13)), 0..6),
        digits in vec((any::<prop::sample::Index>(), b'0'..b':'), 0..6),
    ) {
        let mut archive = varied_layer();
        for (position, bytes) in &changes {
            let start = position.index(archive.len());
            for (byte, new) in archive[start..].iter_mut().zip(bytes) {
                *byte = *new;
            }
        }
        // Another digit often keeps a number or a type valid.
        for (position, digit) in &digits {
            let positions: Vec<_> = (0..archive.len()).filter(|at| archive[*at].is_ascii_digit()).collect();
            archive[positions[position.index(positions.len())]] = *digit;
        }
        // The checksums of the headers would hide everything behind them.
        let (blocks, _) = archive.as_chunks_mut::<512>();
        for header in blocks.iter_mut().filter(|block| &block[257..262] == b"ustar") {
            header[148..156].fill(b' ');
            let sum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
            header[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        }
        let _ = MemoryImage::new(&[varied_layer(), archive]).convert_and_check(MAX_SIZE);
    }
}
