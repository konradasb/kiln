//! EFI programs with any sections, for tests.

/// The position of the main header.
const HEADER: u32 = 64;

/// The alignment of the sections in the file.
const ALIGNMENT: usize = 256;

/// Returns an EFI program with these sections. A name has at most 8 characters. `start` is the
/// beginning of the file, with at most 60 bytes.
///
/// The first section starts at offset 256 if there are at most three.
#[must_use]
pub fn efi_program(start: &[u8], sections: &[(&str, &[u8])]) -> Vec<u8> {
    let mut file = start.to_vec();
    file.resize(0x3c, 0);
    file.extend(HEADER.to_le_bytes());
    // The machine is aarch64, which the parser ignores.
    file.extend(b"PE\0\0\x64\xaa");
    let count = u16::try_from(sections.len()).unwrap_or(u16::MAX);
    file.extend(count.to_le_bytes());
    // There is no optional header after the main header of 24 bytes.
    file.resize(64 + 24, 0);
    let table_size = sections.len().saturating_mul(40);
    let mut position = file.len().saturating_add(table_size);
    for (name, content) in sections {
        position = position.next_multiple_of(ALIGNMENT);
        let mut name = name.as_bytes().to_vec();
        name.resize(8, 0);
        file.extend(name);
        // The section has padding in the file.
        let padded = content.len().next_multiple_of(ALIGNMENT);
        for field in [content.len(), 0x1_0000, padded, position] {
            file.extend(u32::try_from(field).unwrap_or(u32::MAX).to_le_bytes());
        }
        file.extend([0; 16]);
        position = position.saturating_add(content.len());
    }
    for (_, content) in sections {
        file.resize(file.len().next_multiple_of(ALIGNMENT), 0);
        file.extend(*content);
    }
    file
}

/// Returns a unified kernel image with only a kernel.
#[must_use]
pub fn unified_kernel_image(kernel: &[u8]) -> Vec<u8> {
    efi_program(b"MZ", &[(".text", &[]), (".linux", kernel)])
}
