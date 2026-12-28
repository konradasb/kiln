use std::collections::BTreeMap;
use std::convert::Infallible;

use proptest::prelude::*;

use super::*;

/// The physical memory of the tables.
type Tables = BTreeMap<u64, u64>;

fn registers(architecture: Architecture, values: &[(&str, u64)]) -> Registers {
    let read = |name| {
        let value = values.iter().find(|(other, _)| *other == name);
        Ok::<_, Infallible>(Some(value.map_or(0, |(_, value)| u128::from(*value))))
    };
    Registers::read(architecture, read).unwrap()
}

fn long_mode(cr3: u64, cr4: u64) -> Registers {
    let values = [
        ("cr0", 1 << 31 | 1),
        ("efer", 0xd01),
        ("cr3", cr3),
        ("cr4", cr4),
    ];
    registers(Architecture::X86_64, &values)
}

fn arm(control: u64) -> Registers {
    let values = [
        ("SCTLR_EL1", 1),
        ("TCR_EL1", control),
        ("TTBR0_EL1", 0x4000_0000),
        ("TTBR1_EL1", 0x0001_0000_5000_0001),
    ];
    registers(Architecture::Aarch64, &values)
}

fn walk(registers: &Registers, tables: &Tables, address: u64) -> Option<(u64, u64)> {
    let read = |address: GuestAddress| tables.get(&address.as_u64()).copied();
    let translation = translate(registers, address, read)?;
    Some((
        translation.address.as_u64(),
        translation.contiguous.as_u64(),
    ))
}

#[test]
fn addresses_without_paging_are_physical() {
    for architecture in [Architecture::X86_64, Architecture::Aarch64] {
        let registers = registers(architecture, &[]);
        let expected = Some((0x10_0010, 0xff0));
        assert_eq!(walk(&registers, &Tables::new(), 0x10_0010), expected);
    }
}

#[test]
fn four_levels_have_three_page_sizes() {
    let tables = Tables::from([
        // The kernel is at 0xffff_ffff_8000_0000.
        (0x1000 + 511 * 8, 0x2063),
        (0x2000 + 510 * 8, 0x3063),
        (0x3000 + 8 * 8, 0x8000_0000_0100_01e3),
        (0x3000 + 16 * 8, 0x4063),
        (0x4000 + 5 * 8, 0x8000_0000_0777_7063),
        // The direct mapping has pages of 1 GiB.
        (0x1000 + 273 * 8, 0x5063),
        (0x5000 + 8, 0x4000_01e3),
    ]);
    let registers = long_mode(0x1000 | 0x7, 0x20);
    let walk = |address| walk(&registers, &tables, address);
    assert_eq!(walk(0xffff_ffff_8100_1234), Some((0x100_1234, 0x1f_edcc)));
    assert_eq!(walk(0xffff_ffff_8200_5fff), Some((0x777_7fff, 1)));
    assert_eq!(
        walk(0xffff_8880_4000_0010),
        Some((0x4000_0010, 0x3fff_fff0))
    );
    assert_eq!(walk(0xffff_ffff_8200_6000), None);
    assert_eq!(walk(0xffff_ffff_8300_0000), None);
    // Not canonical.
    assert_eq!(walk(0x0000_ffff_8100_1234), None);
    assert_eq!(walk(0xff00_ffff_8100_1234), None);
}

#[test]
fn a_fifth_level_is_used_if_enabled() {
    let tables = Tables::from([
        (0x1000 + 511 * 8, 0x2063),
        (0x2000 + 511 * 8, 0x3063),
        (0x3000 + 510 * 8, 0x4063),
        (0x4000 + 8 * 8, 0x0100_01e3),
    ]);
    let registers = long_mode(0x1000, 1 << 12);
    let expected = Some((0x100_0000, 0x20_0000));
    assert_eq!(walk(&registers, &tables, 0xffff_ffff_8100_0000), expected);
}

#[test]
fn the_paging_modes_of_32_bits_are_not_supported() {
    let registers = registers(Architecture::X86_64, &[("cr0", 1 << 31 | 1)]);
    assert_eq!(walk(&registers, &Tables::new(), 0x1000), None);
}

#[test]
fn arm_kernels_with_small_pages() {
    // Both halves have 48 bits. The kernel half has pages of 4 KiB, like the other one.
    let registers = arm(16 | 16 << 16 | 2 << 30);
    let tables = Tables::from([
        (0x5000_0000 + 256 * 8, 0x5000_1003),
        (0x5000_1000 + 2 * 8, 0x5000_2003),
        (0x5000_2000, 0x0060_0000_4020_0711),
        (0x5000_2000 + 8, 0x5000_3003),
        (0x5000_3000 + 3 * 8, 0x0060_0000_4567_8713),
        // An entry that the guest has cleared, and one with a reserved type.
        (0x5000_3000 + 4 * 8, 0x0060_0000_4567_8712),
        (0x5000_3000 + 5 * 8, 0x0060_0000_4567_8711),
        (0x4000_0000, 0x4000_1003),
        (0x4000_1000, 0x0060_0000_8000_0711),
    ]);
    let walk = |address| walk(&registers, &tables, address);
    assert_eq!(walk(0xffff_8000_8001_0000), Some((0x4021_0000, 0x1f_0000)));
    assert_eq!(walk(0xffff_8000_8020_3008), Some((0x4567_8008, 0xff8)));
    for address in [0x8020_4000, 0x8020_5000, 0x8020_6000] {
        assert_eq!(walk(0xffff_8000_0000_0000 | address), None);
    }
    // The user half, also with a tag.
    assert_eq!(walk(0x1000), Some((0x8000_1000, 0x3fff_f000)));
    assert_eq!(
        walk(0x3400_0000_0000_1000),
        Some((0x8000_1000, 0x3fff_f000))
    );
    assert_eq!(walk(0x0001_0000_0000_1000), None);
}

#[test]
fn arm_kernels_with_large_pages() {
    // 64 KiB with 42 bits: two levels.
    let registers = arm(16 | 22 << 16 | 3 << 30);
    let tables = Tables::from([
        (0x5000_0000 + 4 * 8, 0x5001_0003),
        (0x5001_0000 + 8, 0x0060_0000_4001_0713),
        (0x5000_0000 + 5 * 8, 0x0060_0000_6000_0711),
    ]);
    let base = u64::MAX << 42;
    let walk = |address| walk(&registers, &tables, address);
    assert_eq!(walk(base | 4 << 29 | 0x1_2345), Some((0x4001_2345, 0xdcbb)));
    assert_eq!(
        walk(base | 5 << 29 | 0x10),
        Some((0x6000_0010, 0x1fff_fff0))
    );

    // 16 KiB with 47 bits: three levels.
    let registers = arm(16 | 17 << 16 | 1 << 30);
    let tables = Tables::from([
        (0x5000_0000 + 8, 0x5000_4003),
        (0x5000_4000 + 2 * 8, 0x5000_8003),
        (0x5000_8000 + 3 * 8, 0x0060_0000_4000_c713),
    ]);
    let address = u64::MAX << 47 | 1 << 36 | 2 << 25 | 3 << 14 | 4;
    let expected = Some((0x4000_c004, 0x3ffc));
    assert_eq!(super::tests::walk(&registers, &tables, address), expected);
}

#[test]
fn a_disabled_half_maps_nothing() {
    let tables = Tables::from([(0x4000_0000, 0x0000_0711)]);
    assert_eq!(walk(&arm(16 | 1 << 7), &tables, 0), None);
    assert_eq!(walk(&arm(0), &tables, 0), None);
    // The address has no more bits than the offset in a page.
    assert_eq!(walk(&arm(52), &tables, 0), None);
}

proptest! {
    /// Tables that refer to themselves, and all other values, end the walk after a few reads.
    #[test]
    fn hostile_tables_end_the_walk(
        is_arm: bool,
        values in proptest::collection::vec(any::<u64>(), 5),
        entry: u64,
        address: u64,
    ) {
        let names = if is_arm {
            ["SCTLR_EL1", "TCR_EL1", "TTBR0_EL1", "TTBR1_EL1", "VBAR_EL1"]
        } else {
            ["cr0", "cr3", "cr4", "efer", "cr2"]
        };
        let architecture = if is_arm { Architecture::Aarch64 } else { Architecture::X86_64 };
        let values: Vec<_> = names.into_iter().zip(values).collect();
        let reads = std::cell::Cell::new(0);
        let read = |_| {
            reads.set(reads.get() + 1);
            Some(entry)
        };
        let translation = translate(&registers(architecture, &values), address, read);
        prop_assert!(reads.get() <= 8);
        if let Some(translation) = translation {
            let size = translation.contiguous.as_u64();
            prop_assert!(size > 0);
            prop_assert!(translation.address.as_u64().checked_add(size - 1).is_some());
        }
    }
}
