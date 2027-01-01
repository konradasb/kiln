//! Booting on aarch64.
//!
//! The device tree and the kernel are at the start of RAM:
//!
//! | Offset in RAM | Contents |
//! |---|---|
//! | 0 | The device tree, up to 2 MiB |
//! | 1 MiB | The EFI tables, 64 KiB |
//! | 1 MiB + 64 KiB | The ACPI tables, up to 512 KiB |
//! | 2 MiB | The kernel |
//!
//! The EFI and ACPI tables exist only if they describe the hardware. The device tree then contains
//! only the boot parameters, which are far smaller than 1 MiB.
//!
//! The initramfs is at the end of RAM.

mod compressed_image;
mod entry_state;
mod image;

use std::fs::File;

use kiln_device_tree::{BootParameters, Hardware};
use kiln_memory::{GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

pub(crate) use compressed_image::CompressedImage;
pub use entry_state::EntryState;

use crate::arguments::check_arguments;
use crate::early_memory::{early_memory, without};
use crate::image_loading::Image;
use crate::kernel::PlacedKernel;
use crate::{BootError, BootSources, GuestImages, PreparedGuest, embedded_parts, initramfs};

/// The error message for a file in another format.
pub(crate) const UNKNOWN_FORMAT: &str = "the kernel is not an aarch64 kernel in the format Image";

/// The error message for firmware.
pub(crate) const UNKNOWN_FIRMWARE_FORMAT: &str =
    "Kiln supports firmware only for x86-64 guests; start an aarch64 guest with `boot.kernel`";

/// The space for the description of the hardware. The kernel has to start at a multiple of 2 MiB.
const DESCRIPTION_SPACE: ByteSize = ByteSize::from_mib(2);

/// The offset of the EFI tables from the start of RAM.
const EFI_OFFSET: ByteSize = ByteSize::from_mib(1);

/// The space for the ACPI tables, which is sufficient for several thousand vCPUs.
const ACPI_SPACE: ByteSize = ByteSize::from_kib(512);

/// The maximum length of the command line of Linux, without the terminating zero.
const ARGUMENTS_LIMIT: u32 = 2047;

/// The plan of a boot. The sources are valid, and guest memory is unchanged.
#[derive(Debug)]
pub struct BootPlan<'a> {
    /// The address of the device tree.
    device_tree: GuestAddress,
    /// The kernel.
    kernel: PlacedKernel<'a>,
    /// The size of the pages that the kernel uses, if its header contains it.
    page_size: Option<ByteSize>,
    /// The content of the kernel, if it is compressed.
    compressed_kernel: Option<CompressedImage<'a>>,
    /// The initramfs, if there is one.
    initramfs: Option<Image<'a>>,
    /// The kernel command line.
    arguments: &'a str,
}

/// Validates the sources, and determines their positions.
pub(crate) fn plan<'a>(
    memory: &GuestMemory,
    sources: &BootSources<'a>,
) -> Result<BootPlan<'a>, BootError> {
    let ram = memory.boot_ranges().next();
    let device_tree = ram.map_or(GuestAddress::default(), |ram| ram.start);
    memory.host_range(device_tree, DESCRIPTION_SPACE)?;
    let kernel_base = device_tree
        .checked_add(DESCRIPTION_SPACE)
        .unwrap_or(device_tree);
    let image::PlacedImage {
        kernel,
        compressed: compressed_kernel,
        page_size,
    } = image::place(memory, sources.kernel, kernel_base)?;
    let initramfs = embedded_parts::initramfs(sources)?
        .map(|part| initramfs::place(memory, part, &kernel, initramfs_limit(kernel.start)))
        .transpose()?;
    check_arguments(sources.arguments, ARGUMENTS_LIMIT)?;
    Ok(BootPlan {
        device_tree,
        kernel,
        page_size,
        compressed_kernel,
        initramfs,
        arguments: sources.arguments,
    })
}

/// Returns the address at an offset in the space for the description of the hardware. The space is
/// in RAM, so the address exists.
fn after(start: GuestAddress, offset: ByteSize) -> GuestAddress {
    start.checked_add(offset).unwrap_or(start)
}

/// Returns the highest address at which the initramfs may end. Linux requires that a window of 32
/// GiB, aligned to 1 GiB, contains both the kernel and the initramfs.
fn initramfs_limit(kernel: GuestAddress) -> GuestAddress {
    const GIB: u64 = 1 << 30;
    let window = kernel.as_u64() / GIB * GIB;
    GuestAddress::new(window.saturating_add(32 * GIB))
}

/// Rejects firmware, which needs another memory layout than Kiln has on aarch64.
pub(crate) fn plan_firmware<'a>(
    _memory: &GuestMemory,
    _firmware: &'a File,
) -> Result<BootPlan<'a>, BootError> {
    Err(BootError::UnknownFirmwareFormat)
}

impl<'a> BootPlan<'a> {
    /// Returns the initial state of the first vCPU.
    #[must_use]
    pub fn entry(&self) -> EntryState {
        EntryState {
            address: self.kernel.start,
            device_tree: self.device_tree,
            page_size: self.page_size,
        }
    }

    /// Returns the start of the range for the EFI tables, which has the size
    /// [`kiln_efi::AREA_SIZE`].
    #[must_use]
    pub fn efi_area(&self) -> GuestAddress {
        after(self.device_tree, EFI_OFFSET)
    }

    /// Returns the range for the ACPI tables.
    #[must_use]
    pub fn acpi_area(&self) -> RamRange {
        RamRange {
            start: after(self.efi_area(), kiln_efi::AREA_SIZE),
            size: ACPI_SPACE,
        }
    }

    /// Writes the device tree to guest memory. This must be the memory for which the plan was
    /// created. `random_seed` is for the random number generator of the guest.
    ///
    /// The images are not loaded yet.
    ///
    /// # Errors
    ///
    /// Fails if a file cannot be read, or the device tree is too large.
    pub fn write(
        self,
        memory: &GuestMemory,
        hardware: Hardware<'_>,
        random_seed: [u8; 32],
    ) -> Result<PreparedGuest<'a>, BootError> {
        let Self {
            device_tree,
            kernel,
            page_size: _,
            compressed_kernel,
            initramfs,
            arguments,
        } = self;
        let parameters = BootParameters {
            arguments,
            initramfs: initramfs.map(|image| RamRange {
                start: image.address,
                size: image.size,
            }),
            random_seed,
        };
        let blob = kiln_device_tree::encode(hardware, &parameters)?;
        memory.write_bytes(device_tree, &blob)?;
        let mut images = GuestImages::default();
        // Linux unpacks the initramfs late in its boot, so the kernel is loaded first.
        images.add(initramfs.as_slice(), memory)?;
        images.add(&kernel.images, memory)?;
        images.set_compressed_kernel(compressed_kernel);
        let early_memory = without(&early_memory(memory, &kernel), images.holes());
        Ok(PreparedGuest {
            images,
            early_memory,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_initramfs_is_in_the_window_of_the_kernel() {
        let limit = |kernel| initramfs_limit(GuestAddress::new(kernel)).as_u64() >> 30;
        assert_eq!(limit((4 << 30) + (2 << 20)), 36);
        assert_eq!(limit((6 << 30) - 1), 37);
    }
}
