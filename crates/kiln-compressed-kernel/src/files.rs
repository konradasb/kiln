//! Files that contain a kernel, for tests.
//!
//! The compressed data is valid, but not smaller than the kernel. Tests of the decompression need
//! data of another encoder.

/// The size of the headers of an EFI program. The first section starts after them.
const HEADERS: u32 = 256;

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
    let mut header = b"MZ\0\0zimg".to_vec();
    header.extend(HEADERS.to_le_bytes());
    header.extend(size_of_file(data).to_le_bytes());
    header.extend([0; 8]);
    header.extend(compression.as_bytes());
    efi_program(header, *b".data\0\0\0", data)
}

/// Returns an EFI program with a kernel in the section `.linux`, such as a unified kernel image.
#[must_use]
pub fn unified_kernel_image(kernel: &[u8]) -> Vec<u8> {
    efi_program(b"MZ".to_vec(), *b".linux\0\0", kernel)
}

/// Returns an EFI program with an empty section and a section with this content.
fn efi_program(mut file: Vec<u8>, name: [u8; 8], content: &[u8]) -> Vec<u8> {
    file.resize(0x3c, 0);
    file.extend(64_u32.to_le_bytes());
    // The machine is aarch64, and there are two sections.
    file.extend(b"PE\0\0\x64\xaa\x02\0");
    // There is no optional header after the main header of 24 bytes.
    file.resize(64 + 24, 0);
    file.extend(b".text\0\0\0");
    file.extend([0; 32]);
    file.extend(name);
    let size = size_of_file(content);
    for field in [size, 0x1_0000, size, HEADERS] {
        file.extend(field.to_le_bytes());
    }
    file.resize(256, 0);
    file.extend(content);
    file
}

/// Returns the size of a file in a field of 32 bits.
fn size_of_file(content: &[u8]) -> u32 {
    u32::try_from(content.len()).unwrap_or(u32::MAX)
}
