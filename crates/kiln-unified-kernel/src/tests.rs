//! Tests with complete files.

use std::io::Read;

use kiln_test_files::unlinked_file;
use proptest::collection::vec;
use proptest::prelude::*;

use crate::files::{efi_program, unified_kernel_image};
use crate::{FilePart, UnifiedKernel, UnifiedKernelError};

/// The contents of the sections: the kernel, the initramfs and the command line.
type Contents = (Vec<u8>, Option<Vec<u8>>, Option<String>);

/// Parses a file, and returns the contents of its sections.
fn parse(content: &[u8]) -> Result<Option<Contents>, UnifiedKernelError> {
    let file = unlinked_file(content);
    let Some(image) = UnifiedKernel::find(FilePart::whole(&file).unwrap())? else {
        return Ok(None);
    };
    let bytes = |part: FilePart<'_>| {
        let start = usize::try_from(part.position()).unwrap();
        let expected = &content[start..start + part.size().as_usize()];
        let mut bytes = Vec::new();
        part.reader().read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, expected);
        bytes
    };
    let initramfs = image.initramfs().map(bytes);
    Ok(Some((bytes(image.kernel()), initramfs, image.arguments()?)))
}

/// Returns the command line of an image with this section `.cmdline`.
fn arguments(section: &[u8]) -> Result<Option<String>, UnifiedKernelError> {
    let file = efi_program(b"MZ", &[(".linux", b"kernel"), (".cmdline", section)]);
    parse(&file).map(|contents| contents.unwrap().2)
}

#[test]
fn all_sections_are_found_in_any_order() {
    let file = efi_program(
        b"MZ",
        &[
            (".osrel", b"ID=test"),
            (".cmdline", b"root=/dev/vda2 quiet"),
            (".initrd", b"initramfs"),
            (".linux", b"kernel"),
            // Only the first section of each kind counts.
            (".initrd", b"other"),
        ],
    );
    let (kernel, initramfs, arguments) = parse(&file).unwrap().unwrap();
    assert_eq!(kernel, b"kernel");
    assert_eq!(initramfs.unwrap(), b"initramfs");
    assert_eq!(arguments.unwrap(), "root=/dev/vda2 quiet");
}

#[test]
fn the_initramfs_and_the_command_line_are_optional() {
    let empty = efi_program(
        b"MZ",
        &[(".linux", b"kernel"), (".initrd", b""), (".cmdline", b"")],
    );
    for file in [unified_kernel_image(b"kernel"), empty] {
        let contents = parse(&file).unwrap().unwrap();
        assert_eq!(contents, (b"kernel".to_vec(), None, None));
    }
}

#[test]
fn an_empty_section_has_no_command_line() {
    for (section, expected) in [(&b"quiet"[..], true), (b"", false)] {
        let sections = [(".linux", &b"kernel"[..]), (".cmdline", section)];
        let file = unlinked_file(&efi_program(b"MZ", &sections));
        let image = UnifiedKernel::find(FilePart::whole(&file).unwrap());
        assert_eq!(image.unwrap().unwrap().has_arguments(), expected);
    }
}

#[test]
fn the_section_table_is_after_the_optional_header() {
    let mut file = unified_kernel_image(b"kernel");
    // The table has two entries of 40 bytes, and padding follows it.
    file.splice(88..88, [0xff; 8]);
    file.drain(176..184);
    file[84] = 8;
    assert_eq!(parse(&file).unwrap().unwrap().0, b"kernel");
    // The header also contains the number of entries, and the kernel is the second one.
    file[70] = 1;
    assert_eq!(parse(&file).unwrap(), None);
}

#[test]
fn the_first_profile_replaces_shared_sections() {
    let file = efi_program(
        b"MZ",
        &[
            (".linux", b"kernel"),
            (".initrd", b"initramfs"),
            (".cmdline", b"shared"),
            (".profile", b"ID=main"),
            (".cmdline", b"main"),
            (".profile", b"ID=rescue"),
            (".cmdline", b"rescue"),
            (".initrd", b"rescue"),
        ],
    );
    let (_, initramfs, arguments) = parse(&file).unwrap().unwrap();
    assert_eq!(initramfs.unwrap(), b"initramfs");
    assert_eq!(arguments.unwrap(), "main");
}

#[test]
fn the_command_line_is_normalised() {
    for (section, expected) in [
        (&b"quiet\0\0\0"[..], Some("quiet")),
        (b"quiet\0splash", Some("quiet")),
        (b" root=/dev/vda2\nquiet\r\n", Some("root=/dev/vda2 quiet")),
        ("name=\u{e4}".as_bytes(), Some("name=\u{e4}")),
        (b"\n", None),
        (b"\0quiet", None),
    ] {
        assert_eq!(arguments(section).unwrap().as_deref(), expected);
    }
}

#[test]
fn unusable_command_lines_are_rejected_with_the_reason() {
    for (section, expected) in [
        (vec![0xff], "not valid UTF-8"),
        (vec![b'a'; (64 << 10) + 1], "larger than 64 KiB"),
    ] {
        let message = arguments(&section).unwrap_err().to_string();
        assert!(message.contains(expected), "{message}");
    }
    assert!(arguments(&vec![b'a'; 64 << 10]).is_ok());
}

#[test]
fn sections_outside_the_file_are_rejected() {
    for name in [".linux", ".initrd", ".cmdline"] {
        let kernel = (".linux", &b"kernel"[..]);
        let mut file = efi_program(b"MZ", &[(name, b"content"), kernel]);
        // The position of the first section.
        file[108..112].copy_from_slice(&u32::MAX.to_le_bytes());
        let message = parse(&file).unwrap_err().to_string();
        let expected = format!("`{name}` is out of bounds");
        assert!(message.contains(&expected), "{message}");
    }
}

#[test]
fn other_files_are_no_unified_kernel_images() {
    let mut wrong_header = unified_kernel_image(b"kernel");
    wrong_header[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut short_table = efi_program(b"MZ", &[(".linux", b"kernel")]);
    short_table.truncate(100);
    for content in [
        vec![],
        b"MZ".to_vec(),
        b"\x7fELF".repeat(100),
        efi_program(b"MZ", &[(".text", b"code"), (".initrd", b"initramfs")]),
        efi_program(b"", &[(".linux", b"kernel")]),
        wrong_header,
        short_table,
    ] {
        assert!(parse(&content).unwrap().is_none());
    }
}

proptest! {
    #[test]
    fn damaged_files_never_cause_a_panic(
        position in 0..256_usize,
        bytes in vec(any::<u8>(), 1..8),
    ) {
        let mut file = efi_program(
            b"MZ",
            &[(".linux", b"kernel"), (".initrd", b"initramfs"), (".cmdline", b"quiet")],
        );
        for (to, from) in file[position..].iter_mut().zip(bytes) {
            *to = from;
        }
        // The slices in `parse` check the bounds.
        let _ = parse(&file);
    }
}
