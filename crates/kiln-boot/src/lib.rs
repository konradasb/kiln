//! Kernel, initramfs and firmware loader.
//!
//! By default, a guest starts without firmware. This crate places the kernel, the initramfs and the
//! boot parameters in guest memory, and determines the initial state of the first vCPU, like a boot
//! loader.
//!
//! Each architecture has a module with its kernel formats, boot protocols and boot parameters. Both
//! modules define [`BootPlan`] and [`EntryState`]. See decision 0112.
//!
//! On x86-64, a kernel can be an ELF file, such as `vmlinux`, or a `bzImage`. ELF files with a PVH
//! entry point use the PVH protocol. All other kernels use the 64-bit boot protocol of Linux. On
//! aarch64, a kernel has the format `Image`, which can be compressed, and receives its parameters
//! in a device tree. On both, the kernel can be part of a unified kernel image, which can also
//! contain an initramfs and a command line.
//!
//! On x86-64, UEFI firmware can start instead of a kernel, and then loads the boot loader of a
//! disk. For this crate, such firmware is an ELF file with a PVH entry point.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]

#[cfg(target_arch = "aarch64")]
mod aarch64;
mod arguments;
mod early_memory;
mod embedded_parts;
mod error;
mod guest_images;
mod image_loading;
mod initramfs;
mod kernel;
#[cfg(target_arch = "x86_64")]
mod x86_64;

use std::fs::File;

use kiln_memory::{GuestMemory, RamRange};

#[cfg(target_arch = "aarch64")]
use aarch64 as architecture;
#[cfg(target_arch = "x86_64")]
use x86_64 as architecture;

#[cfg(target_arch = "aarch64")]
pub use aarch64::{BootPlan, EntryState};
pub use early_memory::without;
pub use embedded_parts::EmbeddedParts;
pub use error::BootError;
pub use guest_images::{GuestImages, WithheldImages};
#[cfg(target_arch = "x86_64")]
pub use x86_64::{BootPlan, EntryState, FirmwareTables, Processors, ResetRegister};

/// The input of the boot loader.
#[derive(Clone, Copy, Debug)]
pub struct BootSources<'a> {
    /// The kernel.
    pub kernel: &'a File,
    /// The initramfs. Without it, the guest gets the one of a unified kernel image.
    pub initramfs: Option<&'a File>,
    /// The complete kernel command line. That of a unified kernel image is not added, see
    /// [`EmbeddedParts::arguments`].
    pub arguments: &'a str,
}

/// A guest that is ready to boot as soon as its images are loaded.
#[derive(Debug)]
pub struct PreparedGuest<'file> {
    /// The kernel and the initramfs.
    pub images: GuestImages<'file>,
    /// The memory that the kernel uses early in its boot, in the order of use. The guest boots
    /// faster if the host has allocated this memory before.
    pub early_memory: Vec<RamRange>,
}

/// Validates the kernel, the initramfs and the arguments, and determines their positions in guest
/// memory. This function writes nothing. A host with huge pages needs up to 0.5 ms to clear the
/// first page, which would delay the result of the validation.
///
/// # Errors
///
/// Fails if the kernel is not supported, or if the guest has too little memory.
pub fn plan<'a>(
    memory: &GuestMemory,
    sources: &BootSources<'a>,
) -> Result<BootPlan<'a>, BootError> {
    architecture::plan(memory, sources)
}

/// Validates UEFI firmware, and determines its position in guest memory. This function writes
/// nothing.
///
/// # Errors
///
/// Fails if the firmware is not supported, or if the guest has too little memory. All firmware for
/// aarch64 is unsupported.
pub fn plan_firmware<'a>(
    memory: &GuestMemory,
    firmware: &'a File,
) -> Result<BootPlan<'a>, BootError> {
    architecture::plan_firmware(memory, firmware)
}
