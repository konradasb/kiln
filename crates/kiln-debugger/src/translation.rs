//! Translation of virtual addresses by the page tables of a guest.
//!
//! The guest controls the tables, so the walk trusts none of their contents. It reads one entry per
//! level, and the number of levels follows from the address size, which is limited. A table that
//! refers to itself therefore ends the walk like any other table.

mod aarch64;
mod x86_64;

use kiln_units::{ByteSize, GuestAddress};

use crate::{Architecture, Registers};

/// The size of an entry of a table.
const ENTRY_SIZE: u64 = 8;

/// A translated address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Translation {
    /// The physical address.
    pub address: GuestAddress,
    /// The size from this address to the end of its page.
    pub contiguous: ByteSize,
}

/// Translates a virtual address with the page tables that the registers of a vCPU refer to.
/// `read_entry` reads a table entry by physical address. Returns `None` if the address is not
/// mapped, or if the vCPU uses a paging mode that 64-bit kernels only pass through during a boot.
#[must_use]
pub fn translate(
    registers: &Registers,
    address: u64,
    read_entry: impl Fn(GuestAddress) -> Option<u64>,
) -> Option<Translation> {
    match registers.architecture() {
        Architecture::X86_64 => x86_64::translate(registers, address, read_entry),
        Architecture::Aarch64 => aarch64::translate(registers, address, read_entry),
    }
}

/// The meaning of a table entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Entry {
    /// The entry maps nothing.
    Absent,
    /// The entry contains the address of the table of the next level.
    Table(u64),
    /// The entry contains the address of a page of the size of its level.
    Page(u64),
}

/// The geometry of a tree of page tables.
#[derive(Clone, Copy, Debug)]
struct Tree {
    /// The physical address of the first table.
    root: u64,
    /// The number of bits of an address within the smallest page.
    page_bits: u32,
    /// The number of bits of an address that one level translates.
    level_bits: u32,
    /// The number of bits of an address that the tree translates.
    address_bits: u32,
}

impl Tree {
    /// Translates an address. `interpret` returns the meaning of an entry. Its first argument is
    /// the number of levels below the entry.
    fn walk(
        self,
        address: u64,
        read_entry: impl Fn(GuestAddress) -> Option<u64>,
        interpret: impl Fn(u32, u64) -> Entry,
    ) -> Option<Translation> {
        let translated_bits = self.address_bits.checked_sub(self.page_bits)?;
        let levels = translated_bits.div_ceil(self.level_bits);
        let address = address & low_bits(self.address_bits);
        let mut table = self.root;
        for level in (0..levels).rev() {
            let page_bits = level
                .checked_mul(self.level_bits)?
                .checked_add(self.page_bits)?;
            let index = address.checked_shr(page_bits)? & low_bits(self.level_bits);
            let entry = table.checked_add(index.checked_mul(ENTRY_SIZE)?)?;
            match interpret(level, read_entry(GuestAddress::new(entry))?) {
                Entry::Absent => return None,
                Entry::Table(next) => table = next,
                Entry::Page(page) => return Some(within_page(page, address, page_bits)),
            }
        }
        None
    }
}

/// Returns the translation of an address in a page with this physical address and size.
fn within_page(page: u64, address: u64, page_bits: u32) -> Translation {
    let mask = low_bits(page_bits);
    let offset = address & mask;
    Translation {
        address: GuestAddress::new(page & !mask | offset),
        contiguous: ByteSize::from_bytes((mask ^ offset).saturating_add(1)),
    }
}

/// Returns the translation of an address without paging. The size is that of a small page, so the
/// caller checks the existence of the memory page by page.
fn unpaged(address: u64) -> Translation {
    within_page(address, address, 12)
}

/// Returns a number whose lowest `count` bits are set.
fn low_bits(count: u32) -> u64 {
    1_u64
        .checked_shl(count)
        .map_or(u64::MAX, |bit| bit.wrapping_sub(1))
}

#[cfg(test)]
mod tests;
