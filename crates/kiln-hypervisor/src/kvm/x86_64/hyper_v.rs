//! KVM's implementation of the Hyper-V interface.
//!
//! KVM implements the interface itself. A vCPU has it if its `cpuid` leaves declare it, so a
//! restored vCPU has it too. This module enables the parts that need a request, and names the
//! registers that KVM does not list.

use std::ops::RangeInclusive;

use kvm_bindings::{KVM_CAP_HYPERV_ENFORCE_CPUID, KVM_CAP_HYPERV_SYNIC2, kvm_enable_cap};
use kvm_ioctls::VcpuFd;

use super::super::Kvm;
use crate::HypervisorError;

/// The registers of the synthetic interrupt controller and of the synthetic timers. KVM lists only
/// the first register of each group.
const UNLISTED_REGISTERS: [RangeInclusive<u32>; 3] = [
    // The pages for events and for messages.
    0x4000_0082..=0x4000_0083,
    // The interrupt sources.
    0x4000_0090..=0x4000_009f,
    // The configuration and the count of each timer.
    0x4000_00b0..=0x4000_00b7,
];

/// The capabilities that a vCPU with the Hyper-V interface requires, with their first argument and
/// their names for error messages.
const REQUIRED_CAPABILITIES: [(u32, u64, &str); 2] = [
    // Synthetic interrupts. This version does not clear the pages of a restored guest.
    (KVM_CAP_HYPERV_SYNIC2, 0, "KVM_CAP_HYPERV_SYNIC2"),
    // Without this capability, a guest could use functions that its leaves do not declare.
    (
        KVM_CAP_HYPERV_ENFORCE_CPUID,
        1,
        "KVM_CAP_HYPERV_ENFORCE_CPUID",
    ),
];

impl Kvm {
    /// Returns whether vCPUs can have the Hyper-V interface. This requires Linux 5.14, built with
    /// the option `CONFIG_KVM_HYPERV`.
    #[must_use]
    pub fn offers_hyper_v(&self) -> bool {
        let mut required = REQUIRED_CAPABILITIES.iter();
        required.all(|(capability, ..)| self.device.check_extension_raw((*capability).into()) > 0)
    }
}

/// Enables the Hyper-V interface of a vCPU whose leaves declare it.
pub(super) fn enable(vcpu: &VcpuFd) -> Result<(), HypervisorError> {
    for (capability, argument, name) in REQUIRED_CAPABILITIES {
        let request = kvm_enable_cap {
            cap: capability,
            args: [argument, 0, 0, 0],
            ..Default::default()
        };
        vcpu.enable_cap(&request)
            .map_err(|_| HypervisorError::MissingCapability { capability: name })?;
    }
    Ok(())
}

/// Returns the registers of a vCPU with the Hyper-V interface. `listed` are those that KVM lists.
pub(super) fn with_unlisted_registers(listed: &[u32]) -> Vec<u32> {
    let unlisted = UNLISTED_REGISTERS.into_iter().flatten();
    let unlisted = unlisted.filter(|index| !listed.contains(index));
    listed.iter().copied().chain(unlisted).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_register_is_saved_once() {
        let registers = with_unlisted_registers(&[0x10, 0x4000_0080, 0x4000_00b0]);
        assert_eq!(
            registers[..4],
            [0x10, 0x4000_0080, 0x4000_00b0, 0x4000_0082]
        );
        assert_eq!(registers.len(), 3 + 2 + 16 + 7);
    }
}
