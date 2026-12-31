//! Tests with synthetic and invalid kernels.

use kiln_memory::{Backing, x86_64_layout};
use kiln_test_files::unlinked_file;
use kiln_unified_kernel::files::{efi_program, unified_kernel_image};
use kiln_units::ByteSize;
use proptest::prelude::*;

use super::*;
use crate::BootSources;
use crate::x86_64::{FirmwareTables, PARAMETERS, Processors};

/// Loads a file into a guest with 32 MiB of memory. Returns the entry point and the end address.
fn load_bytes(content: &[u8]) -> Result<(Entry, GuestAddress), BootError> {
    let layout = x86_64_layout(ByteSize::from_mib(32));
    let memory = GuestMemory::new(&layout, Backing::Memfd).unwrap();
    let file = unlinked_file(content);
    let kernel = place(&memory, &file)?;
    for image in kernel.placed.images {
        image.load(&memory)?;
    }
    Ok((kernel.entry, kernel.placed.end))
}

/// Returns an ELF file with one segment that contains `code`.
fn elf(physical_address: u64, code: &[u8], memory_size: usize) -> Vec<u8> {
    let mut elf = b"\x7fELF\x02\x01\x01".to_vec();
    elf.resize(16, 0);
    elf.extend([2, 0, 62, 0, 1, 0, 0, 0]);
    for number in [physical_address, 64, 0] {
        elf.extend(number.to_le_bytes());
    }
    elf.extend([0, 0, 0, 0, 64, 0, 56, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
    elf.extend([1, 0, 0, 0, 7, 0, 0, 0]);
    let position = 64 + 56;
    let sizes = [code.len(), memory_size].map(|size| u64::try_from(size).unwrap());
    let [file_size, memory_size] = sizes;
    for number in [position, 0, physical_address, file_size, memory_size, 0] {
        elf.extend(number.to_le_bytes());
    }
    elf.extend(code);
    elf
}

/// Returns an ELF file with this number of segments, at different addresses.
fn elf_with_segments(count: u16) -> Vec<u8> {
    const HEADER_SIZE: usize = 64;

    let mut file = elf(0x10_0000, &[], 0)[..HEADER_SIZE].to_vec();
    file[56..58].copy_from_slice(&count.to_le_bytes());
    for index in 0..count {
        let address = 0x10_0000 + u64::from(index) * 0x1000;
        let segment = &elf(address, &[0xf4], 0x1000)[HEADER_SIZE..];
        file.extend(&segment[..size_of_val(segment) - 1]);
    }
    file.push(0xf4);
    file
}

/// Adds a section header table to an ELF file, with one section without data in the file.
fn with_unwritten_section(elf: Vec<u8>, virtual_address: u64, size: u64) -> Vec<u8> {
    with_section(elf, 3, virtual_address, size)
}

/// Adds the same table with other flags of the section.
fn with_section(mut elf: Vec<u8>, flags: u64, virtual_address: u64, size: u64) -> Vec<u8> {
    let position = u64::try_from(elf.len()).unwrap();
    elf[40..48].copy_from_slice(&position.to_le_bytes());
    elf[58..62].copy_from_slice(&[64, 0, 1, 0]);
    elf.extend([0, 0, 0, 0, 8, 0, 0, 0]);
    for number in [flags, virtual_address, 0, size, 0, 0, 0] {
        elf.extend(u64::to_le_bytes(number));
    }
    elf
}

/// Returns a bzImage with one setup sector, for a kernel with the decompressed size `size`.
fn bz_image(version: u16, load_flags: u16, address: u64, size: u32) -> Vec<u8> {
    let mut image = vec![0; 1024 + 16];
    image[0x1f1] = 1;
    image[0x1f4] = 1;
    image[0x201] = 0x6a;
    image[0x202..0x206].copy_from_slice(b"HdrS");
    image[0x206..0x208].copy_from_slice(&version.to_le_bytes());
    image[0x236..0x238].copy_from_slice(&load_flags.to_le_bytes());
    image[0x258..0x260].copy_from_slice(&address.to_le_bytes());
    image[0x260..0x264].copy_from_slice(&size.to_le_bytes());
    image
}

#[test]
fn an_elf_file_without_notes_uses_the_linux_protocol() {
    let (entry, end) = load_bytes(&elf(0x10_0000, &[0xf4], 0x2000)).unwrap();
    assert_eq!(end, GuestAddress::new(0x10_2000));
    assert!(matches!(
        entry,
        Entry::Linux { address, header: None } if address == GuestAddress::new(0x10_0000)
    ));
}

#[test]
fn a_kernel_finds_the_firmware_tables() {
    let file = unlinked_file(&elf(0x10_0000, &[0xf4], 0x1000));
    let sources = BootSources {
        kernel: &file,
        initramfs: None,
        arguments: "",
    };
    let root = GuestAddress::new(0xe_0000);
    let all = FirmwareTables {
        acpi_root: Some(root),
        processors: Some(Processors {
            count: 2,
            io_apic: 0xfec0_0000,
            io_apic_pins: 24,
        }),
        reset: None,
    };
    for (tables, expected) in [
        (all, (true, root.as_u64())),
        (FirmwareTables::default(), (false, 0)),
    ] {
        let layout = x86_64_layout(ByteSize::from_mib(32));
        let memory = GuestMemory::new(&layout, Backing::Private).unwrap();
        let plan = crate::plan(&memory, &sources).unwrap();
        plan.write(&memory, &tables).unwrap();
        // Linux first searches 1 KiB for the pointer to the MP table, in steps of 16 bytes.
        let mut start = [0; 1024];
        memory
            .read_bytes(GuestAddress::default(), &mut start)
            .unwrap();
        let has_table = start.chunks(16).any(|bytes| bytes.starts_with(b"_MP_"));
        // The field `acpi_rsdp_addr` of the zero page.
        let field = GuestAddress::new(PARAMETERS.as_u64() + 0x70);
        assert_eq!((has_table, memory.read(field).unwrap()), expected);
    }
}

#[test]
fn the_number_of_segments_is_limited() {
    let (_, end) = load_bytes(&elf_with_segments(128)).unwrap();
    assert_eq!(end, GuestAddress::new(0x18_0000));
    let error = load_bytes(&elf_with_segments(129)).unwrap_err();
    assert!(error.to_string().contains("128 segments"), "{error}");
}

#[test]
fn a_unified_kernel_image_contains_a_bz_image() {
    let mut kernel = bz_image(0x20f, 1, 0x100_0000, 0x10_0000);
    kernel[1024..].fill(7);
    let content = efi_program(b"MZ", &[(".initrd", b"initramfs"), (".linux", &kernel)]);
    let layout = x86_64_layout(ByteSize::from_mib(32));
    let memory = GuestMemory::new(&layout, Backing::Memfd).unwrap();
    let file = unlinked_file(&content);
    let placed = place(&memory, &file).unwrap();
    assert!(matches!(
        placed.entry,
        Entry::Linux { address, header: Some(_) } if address == GuestAddress::new(0x100_0200)
    ));
    for image in placed.placed.images {
        image.load(&memory).unwrap();
    }
    let mut loaded = [0; 16];
    let start = GuestAddress::new(0x100_0000);
    memory.read_bytes(start, &mut loaded).unwrap();
    assert_eq!(loaded, [7; 16]);
}

#[test]
fn invalid_unified_kernel_images_are_rejected_with_the_reason() {
    let kernel = bz_image(0x20f, 1, 0x100_0000, 0x10_0000);
    let short = &kernel[..kernel.len() - 1];
    let mut truncated = unified_kernel_image(&kernel);
    truncated.pop();
    for (content, expected) in [
        // The next section follows the kernel, so the file is long enough.
        (
            efi_program(b"MZ", &[(".linux", short), (".initrd", &[1; 512])]),
            "larger than the section `.linux`",
        ),
        (truncated, "section `.linux` is out of bounds"),
        (unified_kernel_image(b"kernel"), "neither"),
        (
            unified_kernel_image(&elf(0x10_0000, &[0xf4], 0x2000)),
            "neither",
        ),
    ] {
        let message = load_bytes(&content).unwrap_err().to_string();
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn padding_in_an_elf_file_is_not_loaded() {
    let elf = with_unwritten_section(elf(0x10_0000, &[7; 0x4000], 0x4000), 0x1000, 0x2000);
    let file = unlinked_file(&elf);
    let layout = x86_64_layout(ByteSize::from_mib(32));
    let memory = GuestMemory::new(&layout, Backing::Memfd).unwrap();
    let kernel = place(&memory, &file).unwrap();
    let images = kernel.placed.images.iter();
    let images: Vec<_> = images
        .map(|image| (image.address.as_u64(), image.size.as_u64()))
        .collect();
    assert_eq!(images, [(0x10_0000, 0x1000), (0x10_3000, 0x1000)]);
    assert_eq!(kernel.placed.end, GuestAddress::new(0x10_4000));
}

#[test]
fn a_missing_section_table_is_ignored() {
    let mut elf = with_unwritten_section(elf(0x10_0000, &[7; 0x4000], 0x4000), 0x1000, 0x2000);
    elf.pop();
    assert_eq!(image_sizes(&elf), [ByteSize::from_kib(16)]);
}

#[test]
fn the_data_after_thread_local_variables_is_loaded() {
    let elf = with_section(elf(0x10_0000, &[7; 0x4000], 0x4000), 0x403, 0x1000, 0x2000);
    assert_eq!(image_sizes(&elf), [ByteSize::from_kib(16)]);
}

/// Returns the sizes of the loaded parts of an ELF file.
fn image_sizes(elf: &[u8]) -> Vec<ByteSize> {
    let file = unlinked_file(elf);
    let layout = x86_64_layout(ByteSize::from_mib(32));
    let memory = GuestMemory::new(&layout, Backing::Memfd).unwrap();
    let kernel = place(&memory, &file).unwrap();
    let images = kernel.placed.images.iter();
    images.map(|image| image.size).collect()
}

#[test]
fn a_bz_image_without_a_number_of_setup_sectors_has_four() {
    let mut content = bz_image(0x20f, 1, 0x100_0000, 0x1000);
    content[0x1f1] = 0;
    content.resize(5 * 512, 0);
    content.extend([7; 16]);
    let file = unlinked_file(&content);
    let layout = x86_64_layout(ByteSize::from_mib(32));
    let memory = GuestMemory::new(&layout, Backing::Memfd).unwrap();
    for image in place(&memory, &file).unwrap().placed.images {
        image.load(&memory).unwrap();
    }
    let start: [u8; 16] = memory.read(GuestAddress::new(0x100_0000)).unwrap();
    assert_eq!(start, [7; 16]);
}

#[test]
fn a_bz_image_needs_memory_for_its_decompressed_size() {
    let (_, end) = load_bytes(&bz_image(0x20f, 1, 0x100_0000, 0x10_0000)).unwrap();
    assert_eq!(end, GuestAddress::new(0x110_0000));
    let too_large = load_bytes(&bz_image(0x20f, 1, 0x100_0000, 0x200_0000));
    assert!(matches!(too_large, Err(BootError::Memory { .. })));
}

#[test]
fn invalid_kernels_are_rejected() {
    let old = load_bytes(&bz_image(0x20b, 1, 0x100_0000, 0x1000));
    assert!(matches!(old, Err(BootError::UnsupportedKernel { .. })));
    let only_32_bit = load_bytes(&bz_image(0x20f, 0, 0x100_0000, 0x1000));
    assert!(matches!(
        only_32_bit,
        Err(BootError::UnsupportedKernel { .. })
    ));
    let larger_in_file = load_bytes(&elf(0x10_0000, &[0; 16], 8));
    assert!(matches!(
        larger_in_file,
        Err(BootError::InvalidKernel { .. })
    ));
    let mut overlapping = elf(0x10_0000, &[1; 16], 16);
    overlapping[56] = 2;
    let segment = overlapping[64..120].to_vec();
    overlapping.splice(120..120, segment);
    let nothing_to_load = elf(0x10_0000, &[], 16);
    for content in [overlapping, nothing_to_load] {
        let refused = load_bytes(&content);
        assert!(matches!(refused, Err(BootError::InvalidKernel { .. })));
    }
    let mut large_notes = elf(0x10_0000, &[0; 16], 16);
    large_notes[64] = 4;
    large_notes[96..104].copy_from_slice(&(64 * 1024 + 1_u64).to_le_bytes());
    let refused = load_bytes(&large_notes);
    assert!(
        matches!(refused, Err(BootError::InvalidKernel { problem }) if problem.contains("notes"))
    );
    let outside_ram = load_bytes(&elf(u64::MAX - 8, &[0; 4], 16));
    assert!(matches!(outside_ram, Err(BootError::Memory { .. })));
    for content in [&b""[..], b"#!/bin/sh", &[0; 4096]] {
        assert!(matches!(load_bytes(content), Err(BootError::UnknownFormat)));
    }
}

#[test]
fn firmware_needs_a_pvh_entry_point() {
    /// The note with the entry point 0x10fff0.
    const NOTE: &[u8] = b"\x04\0\0\0\x04\0\0\0\x12\0\0\0Xen\0\xf0\xff\x10\0";
    let layout = x86_64_layout(ByteSize::from_mib(32));
    let memory = GuestMemory::new(&layout, Backing::Memfd).unwrap();
    let place = |content: &[u8]| {
        let file = unlinked_file(content);
        let kernel = place_firmware(&memory, &file)?;
        Ok::<_, BootError>(kernel.entry)
    };
    let without_entry = elf(0x10_0000, &[1; 64], 64);
    // The second segment contains the note.
    let mut firmware = elf(0x10_0000, NOTE, 64);
    firmware[56] = 2;
    let mut segment = firmware[64..120].to_vec();
    segment[0] = 4;
    segment[8..16].copy_from_slice(&176_u64.to_le_bytes());
    firmware[72..80].copy_from_slice(&176_u64.to_le_bytes());
    firmware.splice(120..120, segment);
    // EDK2 has the machine number of i386.
    for machine in [3, 62] {
        firmware[18] = machine;
        let entry = place(&firmware).unwrap();
        let expected = GuestAddress::new(0x10_fff0);
        assert!(matches!(entry, Entry::Pvh(address) if address == expected));
    }
    firmware[18] = 183;
    let compressed = bz_image(0x20f, 1, 0x100_0000, 0x1000);
    for content in [&without_entry, &firmware, &compressed] {
        let refused = place(content).unwrap_err();
        assert!(matches!(refused, BootError::UnknownFirmwareFormat));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Changes a few bytes of a valid file. The load may fail, but must not panic.
    #[test]
    fn damaged_files_do_not_cause_a_panic(
        is_elf: bool,
        changes in prop::collection::vec((0_usize..1040, any::<u8>()), 1..8),
    ) {
        let mut content = if is_elf {
            elf(0x10_0000, &[0; 1024], 2048)
        } else {
            bz_image(0x20f, 1, 0x100_0000, 0x1000)
        };
        for (position, byte) in changes {
            content[position] = byte;
        }
        let _ = load_bytes(&content);
    }
}
