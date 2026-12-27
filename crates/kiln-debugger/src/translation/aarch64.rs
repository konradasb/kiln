//! Page tables of aarch64, with pages of 4 KiB, 16 KiB and 64 KiB.

use kiln_units::GuestAddress;

use super::{Entry, Translation, Tree, low_bits, unpaged};
use crate::Registers;

/// The bit of `SCTLR_EL1` that enables paging.
const PAGING: u64 = 1;

/// The bit of an address that selects the table of the kernel.
const KERNEL_HALF: u64 = 1 << 55;

/// The bits of an entry, and of `TTBRn_EL1`, that contain an address. Entries of guests with
/// physical addresses of more than 48 bits keep the upper bits elsewhere. Kiln provides no memory
/// there.
const ADDRESS: u64 = 0x0000_ffff_ffff_f000;

/// The bits of `TTBRn_EL1` that contain an address. A table with few entries can start within a
/// page.
const ROOT_ADDRESS: u64 = 0x0000_ffff_ffff_ffc0;

/// The number of bits of an address that the hardware can translate at most.
const MAX_ADDRESS_BITS: u32 = 52;

/// The number of the lower bits of an address. The upper byte can contain a tag.
const UNTAGGED_BITS: u32 = 56;

/// Translates an address.
pub(super) fn translate(
    registers: &Registers,
    address: u64,
    read_entry: impl Fn(GuestAddress) -> Option<u64>,
) -> Option<Translation> {
    if registers.value("SCTLR_EL1") & PAGING == 0 {
        return Some(unpaged(address));
    }
    let tree = tree(registers, address)?;
    // The unused bits of an address below the tag are all equal.
    let unused = low_bits(UNTAGGED_BITS) & !low_bits(tree.address_bits);
    let expected = if address & KERNEL_HALF == 0 {
        0
    } else {
        unused
    };
    if address & unused != expected {
        return None;
    }
    let page_address = ADDRESS & !low_bits(tree.page_bits);
    tree.walk(address, read_entry, |level, entry| {
        match (level, entry & 3) {
            (0, 3) | (1 | 2, 1) => Entry::Page(entry & page_address),
            (1.., 3) => Entry::Table(entry & page_address),
            _ => Entry::Absent,
        }
    })
}

/// Returns the tree for the half of the address space that contains an address. Returns `None` if
/// the guest has disabled it, or if its settings are invalid.
fn tree(registers: &Registers, address: u64) -> Option<Tree> {
    let control = registers.value("TCR_EL1");
    let (root, control, page_bits) = if address & KERNEL_HALF == 0 {
        let page_bits = match control >> 14 & 3 {
            0 => 12,
            1 => 16,
            2 => 14,
            _ => return None,
        };
        (registers.value("TTBR0_EL1"), control, page_bits)
    } else {
        let page_bits = match control >> 30 & 3 {
            1 => 14,
            2 => 12,
            3 => 16,
            _ => return None,
        };
        (registers.value("TTBR1_EL1"), control >> 16, page_bits)
    };
    let is_disabled = control & 1 << 7 != 0;
    let unused_bits = u32::try_from(control & 0x3f).ok()?;
    let address_bits = 64_u32.checked_sub(unused_bits)?;
    if is_disabled || address_bits > MAX_ADDRESS_BITS {
        return None;
    }
    Some(Tree {
        root: root & ROOT_ADDRESS,
        page_bits,
        level_bits: page_bits.checked_sub(3)?,
        address_bits,
    })
}
