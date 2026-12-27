//! Kernel images for x86-64: format detection and placement.

mod bz_image;
mod elf;

use std::fs::File;

use kiln_memory::GuestMemory;
use kiln_units::GuestAddress;

use crate::BootError;
use crate::kernel::PlacedKernel;
pub(super) use bz_image::SetupHeader;

/// A validated kernel. It is not loaded yet.
#[derive(Debug)]
pub(super) struct Kernel<'file> {
    /// The entry point.
    pub(super) entry: Entry,
    /// The position in guest memory.
    pub(super) placed: PlacedKernel<'file>,
}

/// The entry point of a kernel, with its boot protocol.
#[derive(Debug)]
pub(super) enum Entry {
    /// The PVH protocol: 32-bit protected mode without paging, at this address.
    Pvh(GuestAddress),
    /// The 64-bit boot protocol of Linux.
    Linux {
        /// The address of the first instruction.
        address: GuestAddress,
        /// The setup header of a bzImage, which the kernel expects in the zero page. An ELF file
        /// has none.
        header: Option<Box<SetupHeader>>,
    },
}

/// Detects the format of a kernel, validates and places it.
pub(super) fn place<'file>(
    memory: &GuestMemory,
    file: &'file File,
) -> Result<Kernel<'file>, BootError> {
    if let Some(header) = elf::read_header(file)? {
        return elf::place(memory, file, &header);
    }
    if let Some(header) = bz_image::read_header(file)? {
        return bz_image::place(memory, file, header);
    }
    Err(BootError::UnknownFormat)
}

/// Validates and places firmware, which must have a PVH entry point.
pub(super) fn place_firmware<'file>(
    memory: &GuestMemory,
    file: &'file File,
) -> Result<Kernel<'file>, BootError> {
    let header = elf::read_firmware_header(file)?.ok_or(BootError::UnknownFirmwareFormat)?;
    let firmware = elf::place(memory, file, &header)?;
    match firmware.entry {
        Entry::Pvh(_) => Ok(firmware),
        Entry::Linux { .. } => Err(BootError::UnknownFirmwareFormat),
    }
}

#[cfg(test)]
mod tests;
