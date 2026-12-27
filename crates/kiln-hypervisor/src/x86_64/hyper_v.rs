//! The declaration of the Hyper-V interface in the `cpuid` leaves of a vCPU.

use super::CpuidLeaf;

/// The leaf in which a hypervisor declares the interface that it implements.
pub const HYPER_V_INTERFACE: u32 = 0x4000_0001;

/// The value of EAX in the leaf [`HYPER_V_INTERFACE`] of every hypervisor with the interface of
/// Hyper-V.
pub const HYPER_V_SIGNATURE: u32 = u32::from_le_bytes(*b"Hv#1");

/// Returns whether these leaves declare the Hyper-V interface.
#[must_use]
pub fn declares_hyper_v(leaves: &[CpuidLeaf]) -> bool {
    let mut leaves = leaves.iter();
    leaves.any(|leaf| leaf.function == HYPER_V_INTERFACE && leaf.eax == HYPER_V_SIGNATURE)
}
