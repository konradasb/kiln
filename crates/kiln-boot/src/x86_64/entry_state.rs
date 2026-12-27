//! The initial state of the first vCPU.

use kiln_hypervisor::{
    DescriptorTable, GeneralRegisters, HypervisorError, Segment, SystemRegisters, Vcpu,
};
use kiln_memory::GuestMemory;
use kiln_units::{ByteSize, GuestAddress};

use crate::BootError;

/// The address of the global descriptor table.
const DESCRIPTORS: GuestAddress = GuestAddress::new(0x2000);

/// The address of the page tables: one table per level, in consecutive pages.
const PAGE_TABLES: GuestAddress = GuestAddress::new(0x3000);

/// The size of a page table.
const PAGE_TABLE_SIZE: ByteSize = ByteSize::from_kib(4);

/// The page table flags for a present and writable entry.
const PRESENT_AND_WRITABLE: u64 = 0b11;

/// The page table flag for a 2 MiB page.
const LARGE_PAGE: u64 = 1 << 7;

/// The bit of RFLAGS that is always set.
const RFLAGS_RESERVED: u64 = 1 << 1;

/// CR0.PE: protected mode.
const CR0_PROTECTION: u64 = 1 << 0;

/// CR0.ET: always set on modern processors.
const CR0_EXTENSION_TYPE: u64 = 1 << 4;

/// CR0.PG: paging.
const CR0_PAGING: u64 = 1 << 31;

/// CR4.PAE: page table entries of 64 bits.
const CR4_WIDE_ENTRIES: u64 = 1 << 5;

/// EFER.LME: long mode is enabled.
const EFER_LONG_MODE_ENABLED: u64 = 1 << 8;

/// EFER.LMA: long mode is active.
const EFER_LONG_MODE_ACTIVE: u64 = 1 << 10;

/// A flat 4 GiB data segment.
const DATA: Segment = Segment {
    base: 0,
    limit: u32::MAX,
    selector: 0x18,
    attributes: 0xc93,
};

/// A flat 4 GiB segment for 32-bit code.
const CODE_32_BIT: Segment = Segment {
    base: 0,
    limit: u32::MAX,
    selector: 0x10,
    attributes: 0xc9b,
};

/// A flat segment for 64-bit code.
const CODE_64_BIT: Segment = Segment {
    attributes: 0xa9b,
    ..CODE_32_BIT
};

/// The task state segment, which is required in protected mode.
const TASK_STATE: Segment = Segment {
    base: 0,
    limit: 0x67,
    selector: 0x20,
    attributes: 0x8b,
};

/// The initial state of the first vCPU.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntryState {
    /// The general registers.
    general: GeneralRegisters,
    /// The code segment, which determines the instruction width.
    code: Segment,
    /// The global descriptor table.
    descriptors: DescriptorTable,
    /// The control register for protected mode and paging.
    cr0: u64,
    /// The address of the page tables.
    cr3: u64,
    /// The control register for the page table format.
    cr4: u64,
    /// The register for long mode.
    efer: u64,
}

impl EntryState {
    /// Returns the state for the PVH protocol: 32-bit protected mode without paging, and the
    /// address of the start info in EBX.
    pub(crate) fn protected_mode(entry: GuestAddress, start_info: GuestAddress) -> Self {
        Self {
            general: GeneralRegisters {
                rip: entry.as_u64(),
                rbx: start_info.as_u64(),
                rflags: RFLAGS_RESERVED,
                ..Default::default()
            },
            code: CODE_32_BIT,
            descriptors: DescriptorTable::default(),
            cr0: CR0_PROTECTION | CR0_EXTENSION_TYPE,
            cr3: 0,
            cr4: 0,
            efer: 0,
        }
    }

    /// Returns the state for the 64-bit protocol of Linux: long mode, an identity mapping of the
    /// first GiB, and the address of the zero page in RSI. This state requires the tables from
    /// [`write_tables`].
    pub(crate) fn long_mode(entry: GuestAddress, zero_page: GuestAddress) -> Self {
        Self {
            general: GeneralRegisters {
                rip: entry.as_u64(),
                rsi: zero_page.as_u64(),
                rflags: RFLAGS_RESERVED,
                ..Default::default()
            },
            code: CODE_64_BIT,
            descriptors: DescriptorTable {
                base: DESCRIPTORS.as_u64(),
                limit: 0x1f,
            },
            cr0: CR0_PROTECTION | CR0_EXTENSION_TYPE | CR0_PAGING,
            cr3: PAGE_TABLES.as_u64(),
            cr4: CR4_WIDE_ENTRIES,
            efer: EFER_LONG_MODE_ENABLED | EFER_LONG_MODE_ACTIVE,
        }
    }

    /// Applies the state to a new vCPU.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects the registers.
    pub fn apply(&self, vcpu: &dyn Vcpu) -> Result<(), HypervisorError> {
        let before = vcpu.system_registers()?;
        vcpu.set_system_registers(&SystemRegisters {
            cs: self.code,
            ds: DATA,
            es: DATA,
            fs: DATA,
            gs: DATA,
            ss: DATA,
            tr: TASK_STATE,
            gdt: self.descriptors,
            idt: DescriptorTable::default(),
            cr0: self.cr0,
            cr3: self.cr3,
            cr4: self.cr4,
            efer: self.efer,
            ..before
        })?;
        vcpu.set_general_registers(&self.general)
    }
}

/// Writes the page tables and the global descriptor table for [`EntryState::long_mode`].
pub(super) fn write_tables(memory: &GuestMemory) -> Result<(), BootError> {
    // The boot protocol of Linux prescribes the selectors 0x10 and 0x18, so the first two entries
    // are empty.
    let descriptors = [0, 0, descriptor(CODE_64_BIT), descriptor(DATA)];
    memory.write(DESCRIPTORS, &descriptors)?;
    write_page_tables(memory)
}

/// Writes an identity mapping of the first GiB, with 2 MiB pages.
fn write_page_tables(memory: &GuestMemory) -> Result<(), BootError> {
    let mut table = PAGE_TABLES;
    for _ in 0..2 {
        // The addresses are constants, so the addition cannot overflow.
        let next = table.checked_add(PAGE_TABLE_SIZE).unwrap_or(table);
        memory.write(table, &(next.as_u64() | PRESENT_AND_WRITABLE))?;
        table = next;
    }
    let mut pages = [0_u64; 512];
    for (number, page) in (0_u64..).zip(&mut pages) {
        *page = number << 21 | LARGE_PAGE | PRESENT_AND_WRITABLE;
    }
    Ok(memory.write(table, &pages)?)
}

/// Returns the segment descriptor in the format of the processor.
fn descriptor(segment: Segment) -> u64 {
    let base = segment.base;
    let attributes = u64::from(segment.attributes);
    // With the granularity attribute, the limit is a number of pages with 20 bits.
    let counts_pages = segment.attributes & 1 << 11 != 0;
    let limit = u64::from(segment.limit) >> if counts_pages { 12 } else { 0 };
    limit & 0xffff
        | (base & 0xff_ffff) << 16
        | (attributes & 0xff) << 40
        | (limit >> 16 & 0xf) << 48
        | (attributes >> 8 & 0xf) << 52
        | (base >> 24 & 0xff) << 56
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors_match_the_processor_manual() {
        assert_eq!(descriptor(CODE_64_BIT), 0x00af_9b00_0000_ffff);
        assert_eq!(descriptor(DATA), 0x00cf_9300_0000_ffff);
        let task_state = Segment {
            base: 0x1234_5678,
            ..TASK_STATE
        };
        assert_eq!(descriptor(task_state), 0x1200_8b34_5678_0067);
    }
}
