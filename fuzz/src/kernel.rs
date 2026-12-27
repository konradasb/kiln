//! The boot images of a guest.

use std::fs::{self, File};
use std::path::Path;

use arbitrary::Arbitrary;
use kiln_boot::{BootSources, GuestImages, plan, plan_firmware};
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_units::ByteSize;

use crate::directory::Directory;

#[cfg(target_arch = "aarch64")]
mod aarch64;
#[cfg(target_arch = "x86_64")]
mod x86_64;

#[cfg(target_arch = "aarch64")]
use aarch64 as architecture;
#[cfg(target_arch = "x86_64")]
use x86_64 as architecture;

pub(crate) use architecture::kernel_with_code;
use architecture::{Kernel, Parameters};

/// The images and the boot parameters.
#[derive(Arbitrary, Debug)]
struct Input<'data> {
    /// The kernel.
    kernel: Kernel<'data>,
    /// The initramfs.
    initramfs: Option<&'data [u8]>,
    /// The kernel command line.
    arguments: &'data str,
    /// The other boot parameters.
    parameters: Parameters,
    /// Whether the images are loaded a second time, as for a running guest.
    is_loaded_late: bool,
}

/// A number that is either plausible or likely to overflow.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Number {
    /// A page-aligned number up to 256 MiB, a range in which the RAM ends.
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
            Self::Pages(count) => u64::from(count) << 12,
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
    let directory = Directory::new();
    let kernel = file(&directory.path("kernel"), &input.kernel.content());
    let initramfs = input
        .initramfs
        .map(|content| file(&directory.path("initramfs"), content));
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
            if input.is_loaded_late && !is_compressed {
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
    images.withhold(&memory).unwrap().load().unwrap();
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

/// Returns a readable file with this content.
fn file(path: &Path, content: &[u8]) -> File {
    fs::write(path, content).unwrap();
    File::open(path).unwrap()
}
