//! The MP table, which described the processors of a PC before ACPI (Intel `MultiProcessor`
//! Specification 1.4).
//!
//! Kernels with ACPI support do not need this table, but Linux searches for it nevertheless.
//! Without a table, Linux searches 64 KiB in steps of 16 bytes with a new mapping for each step,
//! which costs 4 ms per boot. The search begins at the start of memory, so the pointer to the table
//! is there.

use kiln_memory::GuestMemory;
use kiln_units::GuestAddress;

use crate::BootError;

/// The address of the pointer to the table.
const POINTER: GuestAddress = GuestAddress::new(0x10);

/// The address of the table. The region has a size of 64 KiB.
const TABLE: GuestAddress = GuestAddress::new(0x1_0000);

/// The version of the specification: 1.4.
const REVISION: u8 = 4;

/// The address of the local APIC.
const LOCAL_APIC: u32 = 0xfee0_0000;

/// The version of the local APIC in KVM.
const LOCAL_APIC_VERSION: u8 = 0x14;

/// The version of the I/O APIC.
const IO_APIC_VERSION: u8 = 0x11;

/// The APIC ID that addresses all processors.
const ALL_PROCESSORS: u8 = 0xff;

/// The ID of the ISA bus, which is the only bus in the table.
const ISA_BUS: u8 = 0;

/// The processors and the interrupt controller of a guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Processors {
    /// The number of vCPUs. Their APIC IDs begin at 0.
    pub count: u32,
    /// The address of the I/O APIC.
    pub io_apic: u32,
    /// The number of pins of the I/O APIC. Each is connected to the ISA interrupt with the same
    /// number.
    pub io_apic_pins: u8,
}

/// Writes the table and the pointer to it.
pub(super) fn write(memory: &GuestMemory, processors: Processors) -> Result<(), BootError> {
    memory.write_bytes(TABLE, &table(processors))?;
    let mut pointer = b"_MP_".to_vec();
    pointer.extend(u32::try_from(TABLE.as_u64()).unwrap_or(0).to_le_bytes());
    // The size in units of 16 bytes, the version, the checksum, and five feature bytes without
    // features.
    pointer.extend([1, REVISION, 0, 0, 0, 0, 0, 0]);
    pointer[10] = checksum(&pointer);
    Ok(memory.write_bytes(POINTER, &pointer)?)
}

/// Returns the table.
fn table(processors: Processors) -> Vec<u8> {
    let entries = entries(processors);
    let content = entries.concat();
    let length = u16::try_from(44 + content.len()).unwrap_or(u16::MAX);
    let count = u16::try_from(entries.len()).unwrap_or(u16::MAX);
    let mut table = b"PCMP".to_vec();
    table.extend(length.to_le_bytes());
    table.extend([REVISION, 0]);
    table.extend(b"KILN    MICROVM     ");
    // No OEM table.
    table.extend([0; 6]);
    table.extend(count.to_le_bytes());
    table.extend(LOCAL_APIC.to_le_bytes());
    // No extended table.
    table.extend([0; 4]);
    table.extend(content);
    table[7] = checksum(&table);
    table
}

/// Returns the entries, in ascending order of their types.
fn entries(processors: Processors) -> Vec<Vec<u8>> {
    // The table supports only APIC IDs of 8 bits. ACPI describes the other processors.
    let count = u8::try_from(processors.count).unwrap_or(ALL_PROCESSORS);
    let mut entries = Vec::new();
    for id in 0..count {
        // The processor is usable. The first one is the boot processor.
        let flags = if id == 0 { 0b11 } else { 0b01 };
        let mut entry = vec![0, id, LOCAL_APIC_VERSION, flags];
        // The processor signature and features, which kernels read with CPUID instead.
        entry.extend([0; 16]);
        entries.push(entry);
    }
    entries.push([&[1, ISA_BUS][..], b"ISA   "].concat());
    let io_apic = processors.io_apic.to_le_bytes();
    entries.push([&[2, 0, IO_APIC_VERSION, 1][..], &io_apic].concat());
    for pin in 0..processors.io_apic_pins {
        // An ordinary interrupt, with the polarity and trigger mode of the bus.
        entries.push(vec![3, 0, 0, 0, ISA_BUS, pin, 0, pin]);
    }
    // The first pin of each local APIC is for the legacy interrupt controller, and the second one
    // for non-maskable interrupts.
    for (kind, pin) in [(3, 0), (1, 1)] {
        entries.push(vec![4, kind, 0, 0, ISA_BUS, 0, ALL_PROCESSORS, pin]);
    }
    entries
}

/// Returns the byte that makes the sum of all bytes zero.
fn checksum(bytes: &[u8]) -> u8 {
    bytes
        .iter()
        .fold(0_u8, |sum, byte| sum.wrapping_add(*byte))
        .wrapping_neg()
}

#[cfg(test)]
mod tests {
    use kiln_memory::{Backing, x86_64_layout};
    use kiln_units::ByteSize;

    use super::*;

    /// Returns the size of an entry of this type.
    fn entry_size(kind: u8) -> usize {
        if kind == 0 { 20 } else { 8 }
    }

    #[test]
    fn a_kernel_can_walk_the_table() {
        let layout = x86_64_layout(ByteSize::from_mib(1));
        let memory = GuestMemory::new(&layout, Backing::Private).unwrap();
        for (count, listed) in [(1, 1), (4, 4), (255, 255), (1000, 255)] {
            let processors = Processors {
                count,
                io_apic: 0xfec0_0000,
                io_apic_pins: 8,
            };
            write(&memory, processors).unwrap();
            let pointer: [u8; 16] = memory.read(POINTER).unwrap();
            assert!(pointer.starts_with(b"_MP_") && checksum(&pointer) == 0);
            assert_eq!(pointer[4..8], [0, 0, 1, 0]);

            let header: [u8; 44] = memory.read(TABLE).unwrap();
            let length = usize::from(u16::from_le_bytes([header[4], header[5]]));
            let mut table = vec![0; length];
            memory.read_bytes(TABLE, &mut table).unwrap();
            assert!(table.starts_with(b"PCMP") && checksum(&table) == 0);
            let mut kinds = [0; 5];
            let mut rest = &table[44..];
            while let Some(kind) = rest.first() {
                kinds[usize::from(*kind)] += 1;
                rest = &rest[entry_size(*kind)..];
            }
            assert_eq!(kinds, [listed, 1, 1, 8, 2]);
            let total: u16 = kinds.iter().sum();
            assert_eq!(u16::from_le_bytes([header[34], header[35]]), total);
        }
    }
}
