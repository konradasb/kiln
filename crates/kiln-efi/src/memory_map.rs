//! The memory map, which is the only description of the RAM for a kernel that boots with EFI.

use kiln_memory::RamRange;
use kiln_units::{ByteSize, GuestAddress};

use crate::{Description, EfiError, REGION_ALIGNMENT};

/// The size of a descriptor.
pub(crate) const DESCRIPTOR_SIZE: u32 = 40;

/// The version of the descriptors.
pub(crate) const DESCRIPTOR_VERSION: u32 = 1;

/// The number of address bits within a page of EFI, which has 4 KiB on every architecture.
const PAGE_SHIFT: u32 = 12;

/// The purpose of a region.
#[derive(Clone, Copy, Debug)]
enum Purpose {
    /// RAM without contents.
    FreeRam,
    /// RAM with the ACPI tables.
    AcpiTables,
    /// RAM with the functions for the running kernel, and their data.
    Functions,
    /// The registers of a device that the functions access.
    Registers,
}

impl Purpose {
    /// Returns the type of a region in EFI.
    fn code(self) -> u32 {
        match self {
            Self::FreeRam => 7,
            Self::AcpiTables => 9,
            Self::Functions => 5,
            Self::Registers => 11,
        }
    }

    /// Returns the attributes of a region.
    fn attributes(self) -> u64 {
        /// The region can be mapped without a cache.
        const UNCACHED: u64 = 1 << 0;
        /// The region can be mapped with a write-back cache.
        const WRITE_BACK: u64 = 1 << 3;
        /// The functions need a mapping of the region.
        const RUNTIME: u64 = 1 << 63;
        match self {
            Self::FreeRam | Self::AcpiTables => WRITE_BACK,
            Self::Functions => WRITE_BACK | RUNTIME,
            Self::Registers => UNCACHED | RUNTIME,
        }
    }
}

/// Returns the memory map of a guest whose EFI tables are in `area`.
pub(crate) fn encode(area: RamRange, description: &Description<'_>) -> Result<Vec<u8>, EfiError> {
    let mut used = [
        (area, Purpose::Functions),
        (description.acpi_tables, Purpose::AcpiTables),
    ];
    used.sort_by_key(|(range, _)| range.start);
    let clock = RamRange {
        start: GuestAddress::new(description.clock.start),
        // The mapping of the kernel consists of whole pages.
        size: ByteSize::from_bytes(description.clock.size.next_multiple_of(REGION_ALIGNMENT)),
    };
    for (range, _) in used.iter().chain(&[(clock, Purpose::Registers)]) {
        let is_aligned = |number: u64| number.is_multiple_of(REGION_ALIGNMENT);
        if !is_aligned(range.start.as_u64()) || !is_aligned(range.size.as_u64()) {
            return Err(EfiError::Unaligned { start: range.start });
        }
    }
    let mut map = descriptor(clock, Purpose::Registers);
    for ram in description.ram {
        let mut free = *ram;
        for (range, purpose) in used {
            // The tables are written to guest memory, so they are in RAM.
            let Some(before) = range.start.checked_offset_from(free.start) else {
                continue;
            };
            let Some(after) = free.size.checked_sub(before) else {
                continue;
            };
            let Some(rest) = after.checked_sub(range.size) else {
                continue;
            };
            let end = range.start.checked_add(range.size).unwrap_or(range.start);
            map.extend(descriptor(
                RamRange {
                    size: before,
                    ..free
                },
                Purpose::FreeRam,
            ));
            map.extend(descriptor(range, purpose));
            free = RamRange {
                start: end,
                size: rest,
            };
        }
        map.extend(descriptor(free, Purpose::FreeRam));
    }
    Ok(map)
}

/// Returns the descriptor of a region, or nothing for an empty region.
///
/// The virtual address of each region equals its physical address. The kernel maps the regions at
/// their virtual addresses during a call of a function.
fn descriptor(range: RamRange, purpose: Purpose) -> Vec<u8> {
    if range.size == ByteSize::ZERO {
        return Vec::new();
    }
    let start = range.start.as_u64().to_le_bytes();
    [
        // The type is a 32-bit number, followed by padding.
        u64::from(purpose.code()).to_le_bytes(),
        start,
        start,
        (range.size.as_u64() >> PAGE_SHIFT).to_le_bytes(),
        purpose.attributes().to_le_bytes(),
    ]
    .concat()
}
