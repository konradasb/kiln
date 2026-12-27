//! The start info, which contains the boot parameters of the PVH protocol.

use kiln_memory::GuestMemory;
use kiln_units::{ByteSize, GuestAddress};
use zerocopy::{Immutable, IntoBytes};

use super::{ARGUMENTS, PARAMETERS, Parameters};
use crate::BootError;

/// The signature of the start info.
const MAGIC: u32 = 0x336e_c578;

/// The version of the start info with a memory map.
const VERSION: u32 = 1;

/// The address of the module list. The initramfs is the only module.
const MODULES: GuestAddress = GuestAddress::new(0x1040);

/// The address of the memory map.
const MEMORY_MAP: GuestAddress = GuestAddress::new(0x1080);

/// The start info, `hvm_start_info` in the headers of Xen.
#[derive(Debug, Default, Immutable, IntoBytes)]
#[repr(C)]
struct StartInfo {
    /// The signature.
    magic: u32,
    /// The version of the structure.
    version: u32,
    /// Flags of Xen, always 0.
    flags: u32,
    /// The number of modules.
    module_count: u32,
    /// The address of the module list.
    modules: u64,
    /// The address of the kernel command line.
    arguments: u64,
    /// The address of the root pointer of the ACPI tables, or 0.
    acpi_root: u64,
    /// The address of the memory map.
    memory_map: u64,
    /// The number of entries in the memory map.
    memory_map_count: u32,
    /// Always zero.
    reserved: u32,
}

/// A module, `hvm_modlist_entry` in the headers of Xen.
#[derive(Debug, Default, Immutable, IntoBytes)]
#[repr(C)]
struct Module {
    /// The address of the module.
    start: u64,
    /// The size of the module.
    size: u64,
    /// The address of the arguments of the module, or 0.
    arguments: u64,
    /// Always zero.
    reserved: u64,
}

/// An entry of the memory map, `hvm_memmap_table_entry` in the headers of Xen.
#[derive(Debug, Default, Immutable, IntoBytes)]
#[repr(C)]
struct Range {
    /// The first address.
    start: u64,
    /// The size.
    size: u64,
    /// The type, with the numbers of the E820 map.
    kind: u32,
    /// Always zero.
    reserved: u32,
}

/// Writes the start info, the module list and the memory map.
pub(super) fn write(memory: &GuestMemory, parameters: &Parameters) -> Result<(), BootError> {
    let mut start_info = StartInfo {
        magic: MAGIC,
        version: VERSION,
        arguments: ARGUMENTS.as_u64(),
        acpi_root: parameters.acpi_root.map_or(0, GuestAddress::as_u64),
        memory_map: MEMORY_MAP.as_u64(),
        ..Default::default()
    };
    if let Some(initramfs) = parameters.initramfs {
        let module = Module {
            start: initramfs.start.as_u64(),
            size: initramfs.size.as_u64(),
            ..Default::default()
        };
        memory.write(MODULES, &module)?;
        start_info.modules = MODULES.as_u64();
        start_info.module_count = 1;
    }
    let mut address = MEMORY_MAP;
    for entry in &parameters.memory_map {
        let range = Range {
            start: entry.range.start.as_u64(),
            size: entry.range.size.as_u64(),
            kind: entry.kind.number(),
            reserved: 0,
        };
        memory.write(address, &range)?;
        // Neither addition can overflow, because a guest has only a few ranges of RAM.
        address = address
            .checked_add(ByteSize::from_usize(size_of::<Range>()))
            .unwrap_or(address);
        start_info.memory_map_count = start_info.memory_map_count.saturating_add(1);
    }
    Ok(memory.write(PARAMETERS, &start_info)?)
}
