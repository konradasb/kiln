//! The boot images of a guest.

use std::io::ErrorKind;

use arbitrary::Arbitrary;
use kiln_boot::{BootSources, EmbeddedParts, GuestImages, plan, plan_firmware};
use kiln_memory::{Backing, GuestMemory, MemoryError, RamRange};
use kiln_test_files::TestDirectory;
use kiln_unified_kernel::files::efi_program;
use kiln_units::ByteSize;

use crate::reached::reached;
use image_content::{ImageContent, write_file};

#[cfg(target_arch = "aarch64")]
mod aarch64;
mod image_content;
#[cfg(target_arch = "x86_64")]
mod x86_64;

#[cfg(target_arch = "aarch64")]
use aarch64 as architecture;
#[cfg(target_arch = "x86_64")]
use x86_64 as architecture;

pub(crate) use architecture::kernel_with_code;
use architecture::{Kernel, Parameters};

/// The images and the boot parameters.
///
/// Most inputs are too short for all fields, and the missing fields are zero, `false` or the first
/// variant. The input with only zeros is a valid guest, whose images are loaded late.
#[derive(Arbitrary, Debug)]
struct Input<'data> {
    /// Whether the images are loaded only once, before the start of the guest.
    is_loaded_early: bool,
    /// Whether the files are sparse.
    is_sparse: bool,
    /// The kernel.
    kernel: Kernel<'data>,
    /// The initramfs.
    initramfs: Option<ImageContent<'data>>,
    /// The kernel command line.
    arguments: &'data str,
    /// The other boot parameters.
    parameters: Parameters,
    /// The initramfs in the file of the kernel, which is then a unified kernel image.
    embedded_initramfs: Option<ImageContent<'data>>,
}

/// A number that is either plausible or likely to overflow.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Number {
    /// A page-aligned number up to 64 MiB, a range in which the RAM ends.
    Pages(u16),
    /// A small number.
    Small(u8),
    /// A number close to the maximum.
    NearEnd(u8),
    /// An arbitrary number.
    Any(u64),
}

impl Number {
    /// Returns the number.
    fn value(self) -> u64 {
        match self {
            Self::Pages(count) => u64::from(count % (1 << 14)) << 12,
            Self::Small(number) => number.into(),
            Self::NearEnd(distance) => u64::MAX - u64::from(distance),
            Self::Any(number) => number,
        }
    }
}

/// Loads arbitrary images. Everything that a kernel accesses first is in RAM.
pub fn kernel(data: &[u8]) {
    let Some(input) = crate::input::<Input<'_>>(data) else {
        return;
    };
    let directory = TestDirectory::new("fuzz");
    let file = |name, content: &[u8]| write_file(&directory.join(name), content, input.is_sparse);
    let mut kernel = input.kernel.content();
    let embedded = input.embedded_initramfs.as_ref();
    if let Some(embedded) = embedded.map(ImageContent::bytes) {
        let sections = [(".linux", &kernel[..]), (".initrd", &embedded)];
        kernel = efi_program(b"MZ", &sections);
    }
    let kernel = file("kernel", &kernel);
    if embedded.is_some() {
        assert!(EmbeddedParts::of(&kernel).is_ok());
    }
    let initramfs = input.initramfs.as_ref();
    let initramfs = initramfs.map(|content| file("initramfs", &content.bytes()));
    let layout = architecture::layout(ByteSize::from_mib(32));
    let memory = GuestMemory::new(&layout, Backing::Memfd).unwrap();
    let sources = BootSources {
        kernel: &kernel,
        initramfs: initramfs.as_ref(),
        arguments: input.arguments,
    };
    // Firmware has the same formats, and the validation writes nothing.
    if let Err(error) = plan_firmware(&memory, &kernel) {
        assert_ne!(error.to_string(), "");
    }
    let written = plan(&memory, &sources).and_then(|plan| input.parameters.write(plan, &memory));
    match written {
        Ok(guest) => {
            let is_compressed = guest.images.has_compressed_kernel();
            if let Err(error) = guest.images.load(&memory) {
                assert!(is_compressed, "{error}");
                return;
            }
            reached("a loaded guest");
            if !input.is_loaded_early && !is_compressed {
                reached("a guest with late images");
                check_late_loading(&guest.images, &layout, &memory);
            }
            for range in guest.early_memory {
                memory.touch(range).unwrap();
            }
        }
        Err(error) => assert_ne!(error.to_string(), ""),
    }
}

/// Loads images as for a running guest, and compares the result with `expected` for each page whose
/// first bytes are not zero there.
fn check_late_loading(images: &GuestImages<'_>, layout: &[RamRange], expected: &GuestMemory) {
    let memory = GuestMemory::new(layout, Backing::Private).unwrap();
    // The boot parameters were written before the images were withheld.
    let parameters_end = layout[0].start.checked_add(ByteSize::from_mib(2)).unwrap();
    let mut withheld = match images.withhold(&memory) {
        // A user without privileges can run the tests of this crate. When fuzzing, this must not
        // hide that no late loading takes place.
        Err(MemoryError::Host { source, .. })
            if source.kind() == ErrorKind::PermissionDenied && !cfg!(feature = "libfuzzer") =>
        {
            return;
        }
        withheld => withheld.unwrap(),
    };
    withheld.load().unwrap();
    // The load leaves out pieces that contain only zeros, and accesses to them block until then.
    drop(withheld);
    for (range, _) in expected.regions() {
        for offset in (0..range.size.as_u64()).step_by(4096) {
            let address = range.start.checked_add(ByteSize::from_bytes(offset));
            let address = address.unwrap();
            if address < parameters_end {
                continue;
            }
            let [found, expected] =
                [&memory, expected].map(|memory| memory.read::<u64>(address).unwrap());
            assert_eq!(found, expected, "{address:?}");
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn a_short_input_describes_a_valid_guest() {
        for data in [&[0; 0][..], &[0; 100]] {
            let input: Input<'_> = crate::input(data).unwrap();
            assert!(!input.is_loaded_early);
            let directory = TestDirectory::new("fuzz");
            let content = input.kernel.content();
            let kernel = write_file(&directory.join("kernel"), &content, input.is_sparse);
            let layout = architecture::layout(ByteSize::from_mib(32));
            let memory = GuestMemory::new(&layout, Backing::Private).unwrap();
            let sources = BootSources {
                kernel: &kernel,
                initramfs: None,
                arguments: input.arguments,
            };
            let plan = plan(&memory, &sources).unwrap();
            let guest = input.parameters.write(plan, &memory).unwrap();
            guest.images.load(&memory).unwrap();
        }
    }

    #[test]
    fn a_kernel_with_a_large_section_of_zeros_is_loaded() {
        // The load leaves out a piece of this kernel.
        super::super::kernel(b"\x04\x03\x81\x0a\xfb\x17\xfb\xd9\x0a\xe8");
    }
}
