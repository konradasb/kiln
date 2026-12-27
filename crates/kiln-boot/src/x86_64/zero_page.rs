//! The zero page (`struct boot_params`), which contains the boot parameters of the Linux protocol.
//!
//! `Documentation/arch/x86/zero-page.rst` in the Linux source specifies the offsets. Kiln sets only
//! a few fields, so this module uses a byte array with offsets, and not a structure with all
//! fields.

use kiln_memory::GuestMemory;
use kiln_units::GuestAddress;

use super::kernel::SetupHeader;
use super::{ARGUMENTS, PARAMETERS, Parameters};
use crate::BootError;

/// The size of the zero page.
const SIZE: usize = 4096;

/// The boot loader type for loaders without an assigned number.
const UNKNOWN_BOOT_LOADER: u8 = 0xff;

/// The offsets of the fields that Kiln sets.
mod offset {
    /// The address of the root pointer of the ACPI tables.
    pub(super) const ACPI_ROOT: usize = 0x070;
    /// The number of entries in the memory map.
    pub(super) const MEMORY_MAP_COUNT: usize = 0x1e8;
    /// The start of the setup header.
    pub(super) const SETUP_HEADER: usize = 0x1f1;
    /// The boot sector signature.
    pub(super) const BOOT_FLAG: usize = 0x1fe;
    /// The setup header signature.
    pub(super) const HEADER_MAGIC: usize = 0x202;
    /// The boot loader type.
    pub(super) const BOOT_LOADER: usize = 0x210;
    /// The address of the initramfs.
    pub(super) const INITRAMFS_ADDRESS: usize = 0x218;
    /// The size of the initramfs.
    pub(super) const INITRAMFS_SIZE: usize = 0x21c;
    /// The address of the kernel command line.
    pub(super) const ARGUMENTS: usize = 0x228;
    /// The memory map.
    pub(super) const MEMORY_MAP: usize = 0x2d0;
}

/// The maximum number of entries in the memory map.
const MEMORY_MAP_CAPACITY: usize = 128;

/// The size of a memory map entry.
const RANGE_SIZE: usize = 20;

/// The zero page.
struct ZeroPage([u8; SIZE]);

impl ZeroPage {
    /// Writes bytes at an offset. All offsets are constants within the page.
    fn put(&mut self, offset: usize, bytes: &[u8]) {
        let field = self.0.iter_mut().skip(offset);
        for (byte, value) in field.zip(bytes) {
            *byte = *value;
        }
    }
}

/// Writes the zero page. An ELF kernel has no setup header, so Kiln creates one with the required
/// fields.
pub(super) fn write(
    memory: &GuestMemory,
    parameters: &Parameters,
    header: Option<&SetupHeader>,
) -> Result<(), BootError> {
    let mut page = ZeroPage([0; SIZE]);
    if let Some(header) = header {
        page.put(offset::SETUP_HEADER, header.as_bytes());
    } else {
        page.put(offset::BOOT_FLAG, &0xaa55_u16.to_le_bytes());
        page.put(offset::HEADER_MAGIC, b"HdrS");
    }
    page.put(offset::BOOT_LOADER, &[UNKNOWN_BOOT_LOADER]);
    page.put(offset::ARGUMENTS, &low_half(ARGUMENTS.as_u64()));
    if let Some(root) = parameters.acpi_root.map(GuestAddress::as_u64) {
        page.put(offset::ACPI_ROOT, &root.to_le_bytes());
    }
    if let Some(initramfs) = parameters.initramfs {
        // Both values fit into 32 bits, because the initramfs is below 4 GiB.
        let address = low_half(initramfs.start.as_u64());
        page.put(offset::INITRAMFS_ADDRESS, &address);
        page.put(offset::INITRAMFS_SIZE, &low_half(initramfs.size.as_u64()));
    }

    let ranges = parameters.memory_map.iter().take(MEMORY_MAP_CAPACITY);
    let table: Vec<u8> = ranges
        .flat_map(|entry| {
            let start = entry.range.start.as_u64().to_le_bytes();
            let size = entry.range.size.as_u64().to_le_bytes();
            let kind = entry.kind.number().to_le_bytes();
            start.into_iter().chain(size).chain(kind)
        })
        .collect();
    page.put(offset::MEMORY_MAP, &table);
    let count = u8::try_from(table.len() / RANGE_SIZE).unwrap_or(u8::MAX);
    page.put(offset::MEMORY_MAP_COUNT, &[count]);
    Ok(memory.write(PARAMETERS, &page.0)?)
}

/// Returns the low 32 bits of a number.
fn low_half(number: u64) -> [u8; 4] {
    let [a, b, c, d, ..] = number.to_le_bytes();
    [a, b, c, d]
}
