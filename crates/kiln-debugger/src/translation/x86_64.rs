//! Page tables of x86-64, with four and five levels.

use kiln_units::GuestAddress;

use super::{Entry, Translation, Tree, unpaged};
use crate::Registers;

/// The bit of CR0 that enables paging.
const PAGING: u64 = 1 << 31;

/// The bit of EFER that reports the 64-bit mode.
const LONG_MODE_ACTIVE: u64 = 1 << 10;

/// The bit of CR4 that selects five levels.
const FIVE_LEVELS: u64 = 1 << 12;

/// The bit of an entry that makes it valid.
const PRESENT: u64 = 1;

/// The bit of an entry above the last level that makes it a large page.
const LARGE_PAGE: u64 = 1 << 7;

/// The bits of an entry, and of CR3, that contain an address.
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

/// Translates an address.
pub(super) fn translate(
    registers: &Registers,
    address: u64,
    read_entry: impl Fn(GuestAddress) -> Option<u64>,
) -> Option<Translation> {
    if registers.value("cr0") & PAGING == 0 {
        return Some(unpaged(address));
    }
    if registers.value("efer") & LONG_MODE_ACTIVE == 0 {
        return None;
    }
    let has_five_levels = registers.value("cr4") & FIVE_LEVELS != 0;
    let tree = Tree {
        root: registers.value("cr3") & ADDRESS,
        page_bits: 12,
        level_bits: 9,
        address_bits: if has_five_levels { 57 } else { 48 },
    };
    // The unused bits of an address are copies of the highest used one.
    let highest = tree.address_bits.checked_sub(1)?;
    let upper = address.checked_shr(highest)?;
    let all = u64::MAX.checked_shr(highest)?;
    if upper != 0 && upper != all {
        return None;
    }
    tree.walk(address, read_entry, |level, entry| match level {
        _ if entry & PRESENT == 0 => Entry::Absent,
        0 => Entry::Page(entry & ADDRESS),
        1 | 2 if entry & LARGE_PAGE != 0 => Entry::Page(entry & ADDRESS),
        _ => Entry::Table(entry & ADDRESS),
    })
}
