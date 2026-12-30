//! Files that contain a kernel, for tests.
//!
//! The compressed data is valid, but not smaller than the kernel. Tests of the decompression need
//! data of another encoder.

use kiln_unified_kernel::files::efi_program;
pub use kiln_unified_kernel::files::unified_kernel_image;

/// The position of the first section in an EFI program of [`efi_program`].
const DATA_POSITION: u32 = 256;

/// Returns an uncompressed kernel of 300 KiB, in the format of Linux for aarch64.
#[must_use]
pub fn image() -> Vec<u8> {
    let start = b"MZ".iter().chain(&[0; 54]).chain(b"ARM\x64").copied();
    start.chain((0..=250).cycle()).take(300 << 10).collect()
}

/// Returns a file in the format gzip.
#[must_use]
pub fn gzip(content: &[u8]) -> Vec<u8> {
    let mut file = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
    for block in content.chunks(usize::from(u16::MAX)) {
        let size = u16::try_from(block.len()).unwrap_or(u16::MAX);
        // A block without compression, which is not the last one.
        file.push(0);
        file.extend(size.to_le_bytes());
        file.extend((!size).to_le_bytes());
        file.extend(block);
    }
    // The last block, which is empty.
    file.extend([1, 0, 0, 0xff, 0xff]);
    file.extend(crc32fast::hash(content).to_le_bytes());
    file.extend(size_of_file(content).to_le_bytes());
    file
}

/// Returns a file in the format Zstandard, without a checksum.
#[must_use]
pub fn zstandard(content: &[u8]) -> Vec<u8> {
    // The magic number, no optional fields, and a history of 128 MiB.
    let mut file = vec![0x28, 0xb5, 0x2f, 0xfd, 0, 0x88];
    for block in content.chunks(128 << 10) {
        // A block without compression, which is not the last one.
        let [low, middle, high, _] = (size_of_file(block) << 3).to_le_bytes();
        file.extend([low, middle, high]);
        file.extend(block);
    }
    // The last block, which is empty.
    file.extend([1, 0, 0]);
    file
}

/// Returns an EFI program that contains compressed data, as Linux creates it. `compression` is the
/// name of the format.
#[must_use]
pub fn zboot(compression: &str, data: &[u8]) -> Vec<u8> {
    let mut start = b"MZ\0\0zimg".to_vec();
    start.extend(DATA_POSITION.to_le_bytes());
    start.extend(size_of_file(data).to_le_bytes());
    start.extend([0; 8]);
    start.extend(compression.as_bytes());
    efi_program(&start, &[(".data", data)])
}

/// Returns the size of a file in a field of 32 bits.
fn size_of_file(content: &[u8]) -> u32 {
    u32::try_from(content.len()).unwrap_or(u32::MAX)
}
