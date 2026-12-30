//! EFI system table through which an aarch64 guest finds ACPI tables without firmware.
//!
//! On aarch64, Linux accepts ACPI tables only from EFI firmware. The EFI stub of the kernel passes
//! the system table and the memory map of the firmware to the kernel in the device tree. This crate
//! writes both itself, so that the guest boots directly, as with a device tree.
//!
//! EFI also has functions that the firmware provides to the running kernel. The only one here
//! returns the time, because Linux has no other clock for this purpose on a machine with ACPI.
//!
//! The crate does not depend on the architecture of the host, so that its tests run everywhere.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]

mod error;
mod machine_name;
mod memory_map;
mod runtime_services;
mod system_table;
mod table_header;

use kiln_bus::BusRange;
use kiln_memory::{GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

pub use error::EfiError;

/// The alignment of every region with a function for the running kernel. It is the largest page
/// size of aarch64.
const REGION_ALIGNMENT: u64 = 64 << 10;

/// The contents of the EFI tables.
#[derive(Clone, Copy, Debug)]
pub struct Description<'a> {
    /// The RAM at boot.
    pub ram: &'a [RamRange],
    /// The range of RAM with the ACPI tables.
    pub acpi_tables: RamRange,
    /// The address of the root pointer of the ACPI tables.
    pub acpi_root: GuestAddress,
    /// The clock, whose first 16 bytes are the current time as an `EFI_TIME` structure.
    pub clock: BusRange,
}

/// The parameters that the EFI stub of Linux passes to the kernel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EfiParameters {
    /// The address of the system table.
    pub system_table: GuestAddress,
    /// The memory map.
    pub memory_map: RamRange,
    /// The size of a descriptor in the memory map, in bytes.
    pub descriptor_size: u32,
    /// The version of the descriptors.
    pub descriptor_version: u32,
}

/// The size of the range that [`write()`] requires.
pub const AREA_SIZE: ByteSize = ByteSize::from_kib(64);

/// Writes the system table, the memory map and the functions to the [`AREA_SIZE`] bytes of RAM at
/// `area`, which must be aligned to 64 KiB.
///
/// # Errors
///
/// Fails if a range is not aligned to 64 KiB, or if the area or the ACPI tables are not in RAM.
pub fn write(
    memory: &GuestMemory,
    area: GuestAddress,
    description: &Description<'_>,
) -> Result<EfiParameters, EfiError> {
    let area = RamRange {
        start: area,
        size: AREA_SIZE,
    };
    let memory_map = memory_map::encode(area, description)?;
    let mut contents = Contents::new(area);
    let services = runtime_services::add(&mut contents, description.clock)?;
    let system_table = system_table::add(&mut contents, services, description.acpi_root)?;
    let memory_map_start = contents.add(&memory_map)?;
    memory.write_bytes(area.start, &contents.bytes)?;
    Ok(EfiParameters {
        system_table,
        memory_map: RamRange {
            start: memory_map_start,
            size: ByteSize::from_usize(memory_map.len()),
        },
        descriptor_size: memory_map::DESCRIPTOR_SIZE,
        descriptor_version: memory_map::DESCRIPTOR_VERSION,
    })
}

/// The contents of the area, which structures are appended to.
#[derive(Debug)]
struct Contents {
    /// The range in guest memory.
    area: RamRange,
    /// The contents so far.
    bytes: Vec<u8>,
}

impl Contents {
    /// The alignment of the structures.
    const ALIGNMENT: usize = 16;

    /// Returns the empty contents of an area.
    fn new(area: RamRange) -> Self {
        Self {
            area,
            bytes: Vec::new(),
        }
    }

    /// Appends a structure, and returns its address.
    fn add(&mut self, structure: &[u8]) -> Result<GuestAddress, EfiError> {
        let start = self.bytes.len().next_multiple_of(Self::ALIGNMENT);
        self.bytes.resize(start, 0);
        self.bytes.extend(structure);
        let has_space = ByteSize::from_usize(self.bytes.len()) <= self.area.size;
        let address = self.area.start.checked_add(ByteSize::from_usize(start));
        address.filter(|_| has_space).ok_or(EfiError::TooLarge)
    }
}

#[cfg(test)]
mod tests;
