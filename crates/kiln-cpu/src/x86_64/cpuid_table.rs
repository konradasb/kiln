//! A table of CPUID leaves with lookup and modification.

use std::ops::RangeInclusive;

use kiln_cpu_profile::CpuVendor;
use kiln_hypervisor::CpuidLeaf;

/// A set of CPUID leaves.
#[derive(Debug)]
pub(super) struct CpuidTable {
    /// The leaves, in no particular order.
    leaves: Vec<CpuidLeaf>,
}

impl CpuidTable {
    /// Creates a table from these leaves.
    pub(super) fn new(leaves: &[CpuidLeaf]) -> Self {
        let leaves = leaves.to_vec();
        Self { leaves }
    }

    /// Returns all leaves.
    pub(super) fn leaves(&self) -> &[CpuidLeaf] {
        &self.leaves
    }

    /// Returns all leaves.
    pub(super) fn into_leaves(self) -> Vec<CpuidLeaf> {
        self.leaves
    }

    /// Returns the vendor of the processor, which determines the location of some fields.
    pub(super) fn vendor(&self) -> CpuVendor {
        let mut leaves = self.leaves.iter();
        match leaves.find(|leaf| leaf.function == 0) {
            // The first letters of "AuthenticAMD" and "HygonGenuine".
            Some(leaf) if [*b"Auth", *b"Hygo"].contains(&leaf.ebx.to_le_bytes()) => CpuVendor::Amd,
            _ => CpuVendor::Intel,
        }
    }

    /// Returns the leaf for a function and an index.
    pub(super) fn answer(&self, function: u32, index: Option<u32>) -> Option<&CpuidLeaf> {
        let mut leaves = self.leaves.iter();
        leaves.find(|leaf| leaf.function == function && leaf.index == index)
    }

    /// Modifies all leaves of a function. Has no effect if the function is not supported.
    pub(super) fn change(&mut self, function: u32, change: impl FnMut(&mut CpuidLeaf)) {
        self.leaves
            .iter_mut()
            .filter(|leaf| leaf.function == function)
            .for_each(change);
    }

    /// Modifies all leaves.
    pub(super) fn change_all(&mut self, change: impl FnMut(&mut CpuidLeaf)) {
        self.leaves.iter_mut().for_each(change);
    }

    /// Replaces all leaves of a function. The function may be unsupported before the call.
    pub(super) fn replace(&mut self, function: u32, answers: impl IntoIterator<Item = CpuidLeaf>) {
        self.leaves.retain(|leaf| leaf.function != function);
        self.leaves.extend(answers);
    }

    /// Returns whether a function is supported.
    pub(super) fn has(&self, function: u32) -> bool {
        self.leaves.iter().any(|leaf| leaf.function == function)
    }

    /// Removes all leaves of a function. The guest then reads zeros.
    pub(super) fn remove(&mut self, function: u32) {
        self.replace(function, []);
    }
}

/// Sets the bits of `mask`.
pub(super) fn set_bits(register: &mut u32, mask: u32) {
    *register |= mask;
}

/// Clears the bits of `mask`.
pub(super) fn clear_bits(register: &mut u32, mask: u32) {
    *register &= !mask;
}

/// Writes a number to a bit field of a register. A number that is too large is replaced by the
/// maximum of the field.
pub(super) fn put(register: &mut u32, bits: RangeInclusive<u32>, number: u32) {
    let width = bits.end().abs_diff(*bits.start()).saturating_add(1);
    let largest = u32::MAX >> 32_u32.saturating_sub(width).min(31);
    *register &= !(largest << bits.start());
    *register |= number.min(largest) << bits.start();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_replaces_only_its_own_bits() {
        let mut register = u32::MAX;
        put(&mut register, 8..=15, 0x12);
        assert_eq!(register, 0xffff_12ff);
        put(&mut register, 26..=31, 100);
        assert_eq!(register, 0xffff_12ff);
        put(&mut register, 0..=31, 7);
        assert_eq!(register, 7);
        put(&mut register, 31..=31, 1);
        assert_eq!(register, 0x8000_0007);
    }
}
