//! Tests that read the tables like the kernel.

use kiln_memory::{Backing, aarch64_layout};
use proptest::prelude::*;

use super::*;

/// The size of the RAM.
const RAM: ByteSize = ByteSize::from_mib(2);

/// The registers of the clock.
const CLOCK: BusRange = BusRange {
    start: 0x904_0000,
    size: 16,
};

/// Returns guest memory, and the address at an offset in its RAM.
fn memory() -> (GuestMemory, impl Fn(u64) -> GuestAddress) {
    let layout = aarch64_layout(RAM);
    let start = layout[0].start;
    let memory = GuestMemory::new(&layout, Backing::Private).unwrap();
    let at = move |offset| start.checked_add(ByteSize::from_bytes(offset)).unwrap();
    (memory, at)
}

/// Writes tables to `area`, with the ACPI tables at `acpi`. Both are offsets in RAM.
fn write_at(area: u64, acpi: u64) -> Result<(GuestMemory, EfiParameters), EfiError> {
    let (memory, at) = memory();
    let ram: Vec<_> = memory.boot_ranges().collect();
    let description = Description {
        ram: &ram,
        acpi_tables: RamRange {
            start: at(acpi),
            size: ByteSize::from_kib(128),
        },
        acpi_root: at(acpi),
        clock: CLOCK,
    };
    let parameters = write(&memory, at(area), &description)?;
    Ok((memory, parameters))
}

/// Reads consecutive 64-bit numbers.
fn numbers<const COUNT: usize>(memory: &GuestMemory, address: u64) -> [u64; COUNT] {
    let mut bytes = vec![0; 8 * COUNT];
    let address = GuestAddress::new(address);
    memory.read_bytes(address, &mut bytes).unwrap();
    let mut numbers = bytes
        .as_chunks()
        .0
        .iter()
        .map(|bytes| u64::from_le_bytes(*bytes));
    std::array::from_fn(|_| numbers.next().unwrap())
}

/// Reads the memory map as the type, the first address and the end of each region.
fn regions(memory: &GuestMemory, parameters: &EfiParameters) -> Vec<(u64, u64, u64)> {
    let map = parameters.memory_map;
    let size = u64::from(parameters.descriptor_size);
    let offsets = (0..map.size.as_u64()).step_by(size.try_into().unwrap());
    let regions = offsets.map(|offset| {
        let [kind, physical, virtual_address, pages, attributes] =
            numbers(memory, map.start.as_u64() + offset);
        assert_eq!(physical, virtual_address);
        // Only the functions and the clock are for the running kernel.
        assert_eq!(attributes >> 63 == 1, [5, 11].contains(&kind));
        (kind, physical, physical + pages * 4096)
    });
    regions.collect()
}

#[test]
fn the_kernel_finds_the_acpi_tables_and_the_functions() {
    let (memory, parameters) = write_at(1 << 20, 1 << 19).unwrap();
    let system_table: [u64; 15] = numbers(&memory, parameters.system_table.as_u64());
    assert_eq!(system_table[0].to_le_bytes(), *b"IBI SYST");
    assert_eq!(system_table[1] >> 32, 120);
    let [.., services, _, count, tables] = system_table;
    let list: [u64; 12] = numbers(&memory, tables);
    assert_eq!(count, 4);
    // The ID of the ACPI root pointer, and its address.
    assert_eq!(list[..2], [0x11d3_e4f1_8868_e871, 0x8188_3cc7_8000_22bc]);
    assert_eq!(list[2], (4 << 30) + (1 << 19));
    // The functions for reading and setting the time are present.
    assert_eq!(numbers(&memory, list[5]), [0x3_0008_0001]);

    let services: [u64; 17] = numbers(&memory, services);
    assert_eq!(services[0].to_le_bytes(), *b"RUNTSERV");
    let [get_time, others @ ..] = &services[3..] else {
        unreachable!("the table has 14 functions")
    };
    assert!(others.iter().all(|function| *function == get_time + 44));
    // The address of the clock follows the code.
    assert_eq!(numbers(&memory, get_time + 56), [CLOCK.start]);
}

#[test]
fn the_kernel_finds_the_name_of_the_machine() {
    let (memory, parameters) = write_at(1 << 20, 1 << 19).unwrap();
    let system_table: [u64; 15] = numbers(&memory, parameters.system_table.as_u64());
    let list: [u64; 12] = numbers(&memory, system_table[14]);
    assert_eq!(list[9..11], [0x4a2c_9794_f2fd_1544, 0x94e3_20cf_bbe5_2e99]);
    let mut entry_point = [0; 24];
    let address = GuestAddress::new(list[11]);
    memory.read_bytes(address, &mut entry_point).unwrap();
    assert!(entry_point.starts_with(b"_SM3_"));
    let sum: u64 = entry_point.iter().map(|byte| u64::from(*byte)).sum();
    assert_eq!(sum % 256, 0);
    let (size, address) = entry_point[12..].split_at(4);
    let size = u32::from_le_bytes(size.try_into().unwrap());
    let mut tables = vec![0; size.try_into().unwrap()];
    let address = GuestAddress::new(u64::from_le_bytes(address.try_into().unwrap()));
    memory.read_bytes(address, &mut tables).unwrap();
    // The second byte is the size without the names. The last table has the type 127.
    let (machine, names) = tables.split_at(tables[1].into());
    assert_eq!((machine[0], machine[4], machine[5]), (1, 1, 2));
    assert_eq!(names, b"Kiln\0KVM virtual machine\0\0\x7f\x04\x01\0\0\0");
}

#[test]
fn an_area_must_be_aligned_and_in_ram() {
    let result = write_at(0x1000, 1 << 20);
    assert!(matches!(result, Err(EfiError::Unaligned { .. })));
    let result = write_at(RAM.as_u64(), 0);
    assert!(matches!(result, Err(EfiError::Memory { .. })));
}

proptest! {
    #[test]
    fn the_memory_map_covers_the_ram_exactly_once(area in 0_u64..32, acpi in 0_u64..31) {
        prop_assume!(area < acpi || area > acpi + 1);
        let (memory, parameters) = write_at(area << 16, acpi << 16).unwrap();
        let mut regions = regions(&memory, &parameters);
        prop_assert_eq!(regions.remove(0), (11, CLOCK.start, CLOCK.start + 0x1_0000));
        let start = 4 << 30;
        let mut end = start;
        for region in &regions {
            prop_assert_eq!(region.1, end);
            end = region.2;
        }
        prop_assert_eq!(end, start + RAM.as_u64());
        let functions = start + (area << 16);
        prop_assert!(regions.contains(&(5, functions, functions + 0x1_0000)));
        let tables = start + (acpi << 16);
        prop_assert!(regions.contains(&(9, tables, tables + 0x2_0000)));
    }
}
