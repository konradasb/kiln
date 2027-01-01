//! Linux kernels in the format `Image`: a header of 64 bytes, which is also executable code, and
//! the uncompressed kernel. `Documentation/arch/arm64/booting.rst` of Linux defines the format.

use std::fs::File;

use kiln_compressed_kernel::Kernel;
use kiln_memory::{GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, transmute};

use super::CompressedImage;
use crate::BootError;
use crate::image_loading::Image;
use crate::kernel::{PlacedKernel, read_structure};

/// The magic number of the format.
const MAGIC: [u8; 4] = *b"ARM\x64";

/// The flag of a kernel for big-endian byte order.
const IS_BIG_ENDIAN: u64 = 1;

/// The header of the format.
#[derive(Clone, Copy, Debug, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct Header {
    /// The first instructions.
    code: [u8; 8],
    /// The offset of the kernel from a 2 MiB boundary.
    offset: u64,
    /// The size of the kernel in memory, including its zero-initialised data.
    memory_size: u64,
    /// The flags.
    flags: u64,
    /// Reserved fields.
    reserved: [u64; 3],
    /// The magic number.
    magic: [u8; 4],
    /// The offset of the EFI header, which direct boot does not use.
    efi_offset: u32,
}

/// A validated kernel with its position in guest memory.
pub(super) struct PlacedImage<'file> {
    /// The kernel.
    pub(super) kernel: PlacedKernel<'file>,
    /// The content of the kernel, if it is compressed.
    pub(super) compressed: Option<CompressedImage<'file>>,
    /// The size of the pages that the kernel uses, if its header contains it.
    pub(super) page_size: Option<ByteSize>,
}

impl Header {
    /// Returns the size of the pages that the kernel uses. Linux has written it since version 4.6.
    fn page_size(&self) -> Option<ByteSize> {
        match self.flags >> 1 & 0b11 {
            1 => Some(ByteSize::from_kib(4)),
            2 => Some(ByteSize::from_kib(16)),
            3 => Some(ByteSize::from_kib(64)),
            _ => None,
        }
    }
}

/// Validates a kernel, and places it at `base`, a multiple of 2 MiB.
pub(super) fn place<'file>(
    memory: &GuestMemory,
    file: &'file File,
    base: GuestAddress,
) -> Result<PlacedImage<'file>, BootError> {
    match kiln_compressed_kernel::find(file)?.ok_or(BootError::UnknownFormat)? {
        Kernel::Image(part) => {
            let header = read_structure(file, part.position())?;
            let header: Header = header.ok_or(BootError::UnknownFormat)?;
            let mut kernel = place_header(memory, &header, part.size(), base)?;
            let image = Image {
                file,
                position: part.position(),
                size: part.size(),
                address: kernel.start,
            };
            image.check(memory)?;
            kernel.images.push(image);
            Ok(PlacedImage {
                kernel,
                compressed: None,
                page_size: header.page_size(),
            })
        }
        Kernel::Compressed(compressed) => {
            let header: Header = transmute!(compressed.header()?);
            let kernel = place_header(memory, &header, ByteSize::ZERO, base)?;
            let compressed = CompressedImage {
                kernel: compressed,
                range: RamRange {
                    start: kernel.start,
                    size: ByteSize::from_bytes(header.memory_size),
                },
            };
            Ok(PlacedImage {
                page_size: header.page_size(),
                kernel,
                compressed: Some(compressed),
            })
        }
    }
}

/// Validates the header of a kernel, and determines the position of the kernel without its content.
/// `file_size` is the size of an uncompressed kernel in its file.
fn place_header<'file>(
    memory: &GuestMemory,
    header: &Header,
    file_size: ByteSize,
    base: GuestAddress,
) -> Result<PlacedKernel<'file>, BootError> {
    if header.magic != MAGIC {
        return Err(BootError::UnknownFormat);
    }
    if header.memory_size == 0 {
        return Err(BootError::UnsupportedKernel {
            problem: "it is older than Linux 3.17",
        });
    }
    if header.flags & IS_BIG_ENDIAN != 0 {
        return Err(BootError::UnsupportedKernel {
            problem: "it uses big-endian byte order",
        });
    }
    let size = ByteSize::from_bytes(header.memory_size).max(file_size);
    let out_of_bounds = || BootError::InvalidKernel {
        problem: "its load address is out of bounds",
    };
    let start = base
        .checked_add(ByteSize::from_bytes(header.offset))
        .ok_or_else(out_of_bounds)?;
    memory.host_range(start, size)?;
    Ok(PlacedKernel {
        start,
        end: start.checked_add(size).ok_or_else(out_of_bounds)?,
        images: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use kiln_compressed_kernel::files::{gzip, unified_kernel_image, zboot, zstandard};
    use kiln_memory::{Backing, aarch64_layout};
    use kiln_test_files::unlinked_file;
    use proptest::prelude::*;

    use super::*;
    use crate::GuestImages;

    /// The number of bytes in the kernel of [`kernel`].
    const KERNEL_SIZE: usize = 100;

    /// Returns a kernel whose code consists of ones.
    fn kernel(offset: u64, memory_size: u64, flags: u64) -> Vec<u8> {
        let header = Header {
            code: [1; 8],
            offset,
            memory_size,
            flags,
            reserved: [0; 3],
            magic: MAGIC,
            efi_offset: 0,
        };
        let mut bytes = header.as_bytes().to_vec();
        bytes.resize(KERNEL_SIZE, 1);
        bytes
    }

    /// Loads a file with an uncompressed kernel, and checks the content.
    fn load(content: &[u8]) -> Result<(u64, u64), BootError> {
        load_from(content, content)
    }

    /// Loads a kernel from a file into a guest with 32 MiB of memory, 2 MiB after the start of RAM.
    /// Returns the offsets of its start and its end in RAM.
    fn load_from(file: &[u8], content: &[u8]) -> Result<(u64, u64), BootError> {
        let layout = aarch64_layout(ByteSize::from_mib(32));
        let memory = GuestMemory::new(&layout, Backing::Private).unwrap();
        let ram = layout[0].start;
        let file = unlinked_file(file);
        let base = ram.checked_add(ByteSize::from_mib(2)).unwrap();
        let PlacedImage {
            kernel, compressed, ..
        } = place(&memory, &file, base)?;
        let mut images = GuestImages::default();
        images.add(&kernel.images, &memory)?;
        images.set_compressed_kernel(compressed);
        images.load(&memory)?;
        let mut loaded = vec![0; content.len()];
        memory.read_bytes(kernel.start, &mut loaded).unwrap();
        assert_eq!(loaded, content);
        let offset = |address: GuestAddress| address.as_u64() - ram.as_u64();
        Ok((offset(kernel.start), offset(kernel.end)))
    }

    #[test]
    fn a_kernel_is_placed_at_its_offset() {
        let (start, end) = load(&kernel(0, 5 << 20, 0b1010)).unwrap();
        assert_eq!((start, end), (2 << 20, 7 << 20));
        let (start, end) = load(&kernel(0x8_0000, 1, 0)).unwrap();
        let size = u64::try_from(KERNEL_SIZE).unwrap();
        assert_eq!((start, end), (0x28_0000, 0x28_0000 + size));
    }

    #[test]
    fn a_kernel_is_loaded_from_all_files_of_distributions() {
        let mut kernel = kernel(0, 5 << 20, 0b1010);
        // Zeros between other data.
        kernel.resize(1 << 20, 0);
        kernel.resize(2 << 20, 3);
        let ubuntu = unified_kernel_image(&zboot("zstd", &zstandard(&kernel)));
        for file in [
            gzip(&kernel),
            zboot("gzip", &gzip(&kernel)),
            zboot("zstd", &zstandard(&kernel)),
            unified_kernel_image(&kernel),
            ubuntu,
        ] {
            assert_eq!(load_from(&file, &kernel).unwrap(), (2 << 20, 7 << 20));
        }
    }

    #[test]
    fn the_header_contains_the_page_size() {
        for (flags, expected) in [
            (0b1000, None),
            (0b1010, Some(4)),
            (0b1100, Some(16)),
            (0b1110, Some(64)),
        ] {
            let kernel = kernel(0, 4096, flags);
            for file in [kernel.clone(), gzip(&kernel)] {
                let layout = aarch64_layout(ByteSize::from_mib(32));
                let memory = GuestMemory::new(&layout, Backing::Private).unwrap();
                let file = unlinked_file(&file);
                let placed = place(&memory, &file, layout[0].start).unwrap();
                assert_eq!(placed.page_size, expected.map(ByteSize::from_kib));
            }
        }
    }

    #[test]
    fn a_kernel_is_not_larger_than_its_header_declares() {
        let mut kernel = kernel(0, 1 << 20, 0);
        kernel.resize((1 << 20) + 1, 1);
        assert!(
            load(&kernel).is_ok(),
            "the uncompressed size is known in advance"
        );
        let message = load_from(&gzip(&kernel), &kernel).unwrap_err().to_string();
        assert!(message.contains("larger than the size"), "{message}");
    }

    #[test]
    fn unsupported_kernels_are_rejected_with_the_reason() {
        for (content, expected) in [
            (kernel(0, 0, 0), "older than Linux 3.17"),
            (kernel(0, 4096, 1), "big-endian"),
            (zboot("lzma", &[1; 100]), "compressed with lzma"),
            (gzip(&[1; 100]), "not an aarch64 kernel"),
            (gzip(&kernel(0, 0, 0)), "older than Linux 3.17"),
            (gzip(&kernel(0, 31 << 20, 0)), "too little memory"),
            (b"\x7fELF".repeat(20), "not an aarch64 kernel"),
            (vec![1; 10], "not an aarch64 kernel"),
            (kernel(0, 31 << 20, 0), "too little memory"),
            (kernel(u64::MAX, 4096, 0), "out of bounds"),
            (kernel(0, u64::MAX, 0), "too little memory"),
        ] {
            let message = load(&content).unwrap_err().to_string();
            assert!(message.contains(expected), "{message}");
        }
    }

    proptest! {
        #[test]
        fn a_damaged_header_never_causes_a_panic(
            position in 0_usize..64,
            bytes in prop::collection::vec(any::<u8>(), 1..16),
        ) {
            let mut content = kernel(0, 4096, 0);
            content[position..position + bytes.len()].copy_from_slice(&bytes);
            let _ = load(&content);
        }
    }
}
