//! The extended processor state (XSAVE): its components and its size in memory.

use crate::x86_64::cpuid_table::CpuidTable;
use crate::x86_64::features::{EXTENDED_STATE, FEATURES};

/// The size of the first two components (x87 and SSE) and the header in bytes.
const LEAST_SIZE: u32 = 576;

/// The feature bit for XSAVE.
const XSAVE: u32 = 1 << 26;

/// The first component with a separate subleaf. The subleaves below describe all components.
const FIRST_PART_WITH_ANSWER: u32 = 2;

/// Updates the subleaves and the total size after the removal of components. Without XSAVE, the
/// whole leaf is removed.
pub(super) fn shrink(table: &mut CpuidTable) {
    let Some(parts) = table.answer(EXTENDED_STATE, Some(0)).copied() else {
        return;
    };
    let features = table.answer(FEATURES, None);
    if features.is_none_or(|leaf| leaf.ecx & XSAVE == 0) {
        table.remove(EXTENDED_STATE);
        return;
    }
    let supervisor_parts = table
        .answer(EXTENDED_STATE, Some(1))
        .map_or([0, 0], |leaf| [leaf.ecx, leaf.edx]);
    let is_there = |index: u32| {
        let word = match index {
            0..32 => parts.eax | supervisor_parts[0],
            _ => parts.edx | supervisor_parts[1],
        };
        word & 1 << (index % 32) != 0
    };
    let mut size = LEAST_SIZE;
    table.change(EXTENDED_STATE, |leaf| {
        let Some(index) = leaf.index.filter(|index| *index >= FIRST_PART_WITH_ANSWER) else {
            return;
        };
        if !is_there(index) {
            // Zero in all registers means that the component does not exist.
            (leaf.eax, leaf.ebx, leaf.ecx, leaf.edx) = (0, 0, 0, 0);
        }
        // EAX contains the size, and EBX the offset. The offset of supervisor components is zero.
        size = size.max(leaf.ebx.saturating_add(leaf.eax));
    });
    table.change(EXTENDED_STATE, |leaf| {
        if leaf.index == Some(0) {
            // KVM updates EBX when the guest enables or disables components.
            leaf.ecx = size;
            leaf.ebx = leaf.ebx.min(size);
        }
    });
}
