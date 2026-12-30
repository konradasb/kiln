//! Tests with complete files. The files `*.zst` are from version 1.6.0 of the reference encoder of
//! Zstandard, and the names contain the level. Together, they use most features of the format.

use std::io::{self, Read};

use kiln_test_files::unlinked_file;
use kiln_units::ByteSize;
use proptest::collection::vec;
use proptest::prelude::*;

use crate::files::{gzip, image, unified_kernel_image, zboot, zstandard};
use crate::{DecodeError, Destination, HEADER_SIZE, Kernel, find};

/// Files in the format Zstandard.
const FRAMES: [&[u8]; 3] = [
    include_bytes!("tests/small.zst"),
    include_bytes!("tests/level-1.zst"),
    include_bytes!("tests/level-22.zst"),
];

/// A size limit for tests of other properties.
const NO_LIMIT: usize = 1 << 30;

/// The memory for a decoded kernel.
struct Memory(Vec<u8>);

impl Destination for Memory {
    fn write(&mut self, offset: ByteSize, bytes: &[u8]) -> io::Result<()> {
        assert_eq!(offset.as_usize(), self.0.len(), "the parts are in order");
        self.0.extend(bytes);
        Ok(())
    }

    fn read(&self, offset: ByteSize, bytes: &mut [u8]) -> io::Result<()> {
        let start = offset.as_usize();
        bytes.copy_from_slice(&self.0[start..start + bytes.len()]);
        Ok(())
    }
}

/// Finds and decodes a kernel of at most `limit` bytes. Checks that the separately decoded header
/// matches.
fn decode(content: &[u8], limit: usize) -> Result<Option<Vec<u8>>, DecodeError> {
    let file = unlinked_file(content);
    match find(&file)? {
        None => Ok(None),
        Some(Kernel::Image(part)) => {
            let start = usize::try_from(part.position()).unwrap();
            let end = start + part.size().as_usize();
            Ok(Some(content[start..end].to_vec()))
        }
        Some(Kernel::Compressed(kernel)) => {
            let mut memory = Memory(Vec::new());
            let size = kernel.decode(&mut memory, ByteSize::from_usize(limit))?;
            assert_eq!(size.as_usize(), memory.0.len());
            if size.as_usize() >= HEADER_SIZE {
                assert_eq!(kernel.header()?, memory.0[..HEADER_SIZE]);
            }
            Ok(Some(memory.0))
        }
    }
}

/// Returns the message of the error for a file.
fn error(content: &[u8]) -> String {
    decode(content, NO_LIMIT).unwrap_err().to_string()
}

/// Decodes a frame with another decoder.
fn decode_with_ruzstd(frame: &[u8]) -> Vec<u8> {
    let mut content = Vec::new();
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(frame).unwrap();
    decoder.read_to_end(&mut content).unwrap();
    content
}

/// Bytes with repetitions, like most files.
fn compressible_bytes() -> impl Strategy<Value = Vec<u8>> {
    let run = (vec(any::<u8>(), 0..40), 1..2000_usize);
    vec(run, 0..30).prop_map(|runs| {
        let runs = runs.into_iter().map(|(bytes, count)| bytes.repeat(count));
        runs.collect::<Vec<_>>().concat()
    })
}

#[test]
fn frames_of_the_reference_encoder_are_decoded() {
    for frame in FRAMES {
        let content = decode(frame, NO_LIMIT).unwrap().unwrap();
        assert!(content == decode_with_ruzstd(frame));
        assert!(content.len() > frame.len());
    }
}

#[test]
fn each_layer_of_a_file_is_removed() {
    let image = image();
    let compressed = [("gzip", gzip(&image)), ("zstd", zstandard(&image))];
    let mut files = vec![image.clone()];
    for (name, data) in compressed {
        files.push(zboot(name, &data));
        files.push(data);
    }
    files.push(zboot("zstd22", &zstandard(&image)));
    for file in files {
        let nested = unified_kernel_image(&file);
        for file in [file, nested] {
            assert!(decode(&file, NO_LIMIT).unwrap().unwrap() == image);
        }
    }
}

#[test]
fn only_an_aarch64_kernel_is_converted_to_an_image() {
    let image = image();
    let convert = |content: &[u8], limit| {
        let file = unlinked_file(content);
        let kernel = find(&file).unwrap().unwrap();
        kernel.to_image(ByteSize::from_usize(limit))
    };
    for file in [image.clone(), gzip(&image)] {
        assert!(convert(&file, image.len()).unwrap() == image);
        let error = convert(&file, image.len() - 1).unwrap_err();
        assert!(matches!(error, DecodeError::TooLarge { .. }), "{error}");
    }
    // The second one ends within the magic number.
    for other in [&[0; 100][..], &image[..58]] {
        let error = convert(&gzip(other), image.len()).unwrap_err();
        assert!(matches!(error, DecodeError::Invalid { .. }), "{error}");
    }
}

#[test]
fn layers_in_another_order_are_unknown() {
    let nested = unified_kernel_image(&unified_kernel_image(&image()));
    assert!(decode(&nested, NO_LIMIT).unwrap().is_none());
    // A compressed file can contain anything. The caller checks the header of the result.
    let nested = gzip(&gzip(&image()));
    assert!(decode(&nested, NO_LIMIT).unwrap().unwrap() == gzip(&image()));
}

#[test]
fn other_files_are_unknown() {
    for content in [
        vec![],
        b"MZ".to_vec(),
        b"\x7fELF".repeat(100),
        efi_program_with_header_at(u32::MAX),
        efi_program_with_header_at(64),
    ] {
        assert!(decode(&content, NO_LIMIT).unwrap().is_none());
    }
}

/// Returns the start of an EFI program whose header is at this position and contains only ones.
fn efi_program_with_header_at(position: u32) -> Vec<u8> {
    let mut content = b"MZ".to_vec();
    content.resize(0x3c, 0);
    content.extend(position.to_le_bytes());
    content.extend(b"PE\0\0");
    content.resize(1000, 0xff);
    content
}

#[test]
fn unsupported_compression_is_named() {
    for (content, expected) in [
        (zboot("lzma", &[0; 100]), "compressed with lzma"),
        (zboot("xzkern", &[0; 100]), "compressed with xzkern"),
        (zboot("\n", &[0; 100]), "compressed with an unknown format"),
        (b"\xfd7zXZ\0".repeat(20), "compressed with xz"),
        (b"\x02\x21\x4c\x18".repeat(20), "compressed with lz4"),
    ] {
        let message = error(&content);
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn invalid_files_are_rejected_with_the_reason() {
    let data = gzip(&image());
    let mut outside = zboot("gzip", &data);
    outside.pop();
    let mut section_outside = unified_kernel_image(&data);
    section_outside.pop();
    let mut wrong_checksum = data.clone();
    let checksum = data.len() - 8;
    wrong_checksum[checksum] ^= 1;
    let mut wrong_checksum_of_frame = FRAMES[0].to_vec();
    *wrong_checksum_of_frame.last_mut().unwrap() ^= 1;
    for (content, expected) in [
        (outside, "compressed data is out of bounds"),
        (section_outside, "section `.linux` is out of bounds"),
        (data[..100].to_vec(), "incomplete"),
        (FRAMES[1][..1000].to_vec(), "incomplete"),
        (zstandard(&image())[..1000].to_vec(), "incomplete"),
        (wrong_checksum, "checksum"),
        (wrong_checksum_of_frame, "checksum"),
        (zboot("zstd", &data), "corrupt"),
        (zboot("gzip", FRAMES[0]), "corrupt"),
    ] {
        let message = error(&content);
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn a_header_of_a_short_kernel_is_an_error() {
    let file = unlinked_file(&gzip(&[1; HEADER_SIZE - 1]));
    let Some(Kernel::Compressed(kernel)) = find(&file).unwrap() else {
        panic!("the file is a gzip file");
    };
    let message = kernel.header().unwrap_err().to_string();
    assert!(message.contains("shorter than the header"), "{message}");
}

#[test]
fn the_output_is_limited() {
    for data in [gzip(&image()), zstandard(&image())] {
        let size = image().len();
        assert!(decode(&data, size).is_ok());
        for limit in [0, 1, size - 1] {
            let result = decode(&data, limit);
            assert!(matches!(result, Err(DecodeError::TooLarge { .. })));
        }
    }
}

#[test]
fn compressed_data_without_output_is_limited() {
    // Each block has no content.
    let mut frame = zstandard(&[]);
    frame.truncate(frame.len() - 3);
    frame.resize(1 << 20, 0);
    let result = decode(&frame, 1000);
    assert!(matches!(result, Err(DecodeError::TooLarge { .. })));
    // The header must be at the start.
    let file = unlinked_file(&frame);
    let Some(Kernel::Compressed(kernel)) = find(&file).unwrap() else {
        panic!("the file is a frame");
    };
    assert!(kernel.header().is_err());
}

#[test]
fn several_compressed_files_in_a_row_are_refused() {
    // The programs `gzip` and `zstd` would concatenate the contents.
    for data in [gzip(&image()), zstandard(&image())] {
        let twice = [&data[..], &data[..]].concat();
        assert!(error(&twice).contains("several compressed files"));
        // Linux appends the size of the kernel to a frame.
        for rest in [&data[..1], &[0, 0, 5, 0], &[0; 100]] {
            let padded = [&data[..], rest].concat();
            assert!(decode(&padded, NO_LIMIT).unwrap().unwrap() == image());
        }
    }
}

#[test]
fn optional_fields_of_gzip_are_skipped() {
    let content = gzip(&image());
    let with_fields = |flags: u8, fields: &[u8]| {
        let mut file = [&content[..10], fields, &content[10..]].concat();
        file[3] = flags;
        file
    };
    for (flags, fields) in [
        // The flag for a text has no field.
        (1, &b""[..]),
        (1 << 1, b"\x12\x34"),
        (1 << 2, b"\x03\0abc"),
        (1 << 3, b"Image\0"),
        (1 << 4, b"comment\0"),
        (0b1_1111, b"\x03\0abcImage\0comment\0\x12\x34"),
    ] {
        let file = with_fields(flags, fields);
        assert!(decode(&file, NO_LIMIT).unwrap().unwrap() == image());
    }
    assert!(error(&with_fields(1 << 5, b"")).contains("corrupt"));
}

#[test]
fn the_literals_of_a_block_have_at_most_128_kib() {
    let with_literals = |count: u32| {
        // A compressed block of 5 bytes: the number of literals, their only value, and no
        // sequences.
        let [low, middle, high, _] = (count << 4 | 0b1101).to_le_bytes();
        let block = [5 << 3 | 0b101, 0, 0, low, middle, high, b'a', 0];
        let mut frame = zstandard(&[]);
        frame.truncate(frame.len() - 3);
        frame.extend(block);
        frame.resize(HEADER_SIZE, 0);
        frame
    };
    let decoded = decode(&with_literals(128 << 10), NO_LIMIT);
    assert!(decoded.unwrap().unwrap() == vec![b'a'; 128 << 10]);
    assert!(error(&with_literals((128 << 10) + 1)).contains("corrupt"));
}

proptest! {
    #[test]
    fn compressed_bytes_are_decoded(content in compressible_bytes()) {
        let gzip_header = &gzip(&[])[..10];
        let checksum = crc32fast::hash(&content).to_le_bytes();
        let size = u32::try_from(content.len()).unwrap().to_le_bytes();
        let level = ruzstd::encoding::CompressionLevel::Fastest;
        let files = [
            [
                gzip_header,
                &miniz_oxide::deflate::compress_to_vec(&content, 6),
                &checksum,
                &size,
                // Data after the end.
                &[0; HEADER_SIZE],
            ].concat(),
            [
                &ruzstd::encoding::compress_to_vec(content.as_slice(), level)[..],
                &[0; HEADER_SIZE],
            ].concat(),
        ];
        for file in files {
            let decoded = decode(&file, content.len()).unwrap().unwrap();
            prop_assert!(decoded == content);
        }
    }

    #[test]
    fn damaged_files_never_cause_a_panic(
        frame in 0..FRAMES.len(),
        position in any::<prop::sample::Index>(),
        bytes in vec(any::<u8>(), 1..8),
        layers in 0..3,
    ) {
        let mut file = FRAMES[frame].to_vec();
        if layers > 0 {
            file = zboot("zstd", &file);
        }
        if layers > 1 {
            file = unified_kernel_image(&file);
        }
        // Damage near the start is more interesting than in the literals.
        let end = file.len().min(2000);
        let position = position.index(end);
        for (to, from) in file[position..].iter_mut().zip(bytes) {
            *to = from;
        }
        let _ = decode(&file, NO_LIMIT);
    }

    #[test]
    fn arbitrary_blocks_never_cause_a_panic(content in vec(any::<u8>(), 0..300)) {
        let mut frame = zstandard(&[]);
        frame.truncate(frame.len() - 3);
        let header = u32::try_from(content.len()).unwrap() << 3 | 0b101;
        frame.extend(&header.to_le_bytes()[..3]);
        frame.extend(&content);
        frame.resize(frame.len().max(HEADER_SIZE), 0);
        let _ = decode(&frame, NO_LIMIT);
    }
}
