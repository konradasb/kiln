//! Accesses outside the memory of the guest that KVM cannot decode.
//!
//! The processor describes an access to the hypervisor only if the instruction loads or stores one
//! general-purpose register. KVM passes such an access to the devices. For all other instructions,
//! such as `stp`, SIMD and atomic instructions, KVM knows only the address. By default, `KVM_RUN`
//! then fails, which would end the VM.
//!
//! Kiln requests an exit for these accesses instead, and answers it with a synchronous external
//! abort, the exception for a failed access on real hardware. Linux ends a process that causes it
//! with `SIGBUS`.
//!
//! A decoded write that no device accepts has no effect, and causes no abort. Linux before 6.13
//! and its older stable versions cannot abort such an access: KVM skips the instruction although an
//! exception is pending, injects an interrupt instead of the abort, and logs a kernel warning on
//! the host. A guest could cause this warning at any time.

use kvm_bindings::{
    KVM_CAP_ARM_INJECT_EXT_DABT, KVM_CAP_ARM_NISV_TO_USER, kvm_enable_cap, kvm_vcpu_events,
};
use kvm_ioctls::VmFd;

use super::super::refused;
use super::super::vcpu::KvmVcpu;
use kiln_hypervisor::HypervisorError;

/// Requests an exit for each access that KVM cannot decode. Linux before 5.5 does not support this,
/// and such an access then ends the VM.
pub(super) fn request_exits(vm: &VmFd) -> Result<(), HypervisorError> {
    let capabilities = [KVM_CAP_ARM_NISV_TO_USER, KVM_CAP_ARM_INJECT_EXT_DABT];
    let mut capabilities = capabilities.into_iter();
    if !capabilities.all(|capability| vm.check_extension_raw(capability.into()) > 0) {
        return Ok(());
    }
    let request = kvm_enable_cap {
        cap: KVM_CAP_ARM_NISV_TO_USER,
        ..kvm_enable_cap::default()
    };
    vm.enable_cap(&request)
        .map_err(refused("request exits for undecoded memory accesses"))
}

impl KvmVcpu {
    /// Injects an external abort for the access that caused the last exit, which must be
    /// `KVM_EXIT_ARM_NISV`. KVM knows the address of the access.
    pub(crate) fn abort_access(&self) -> Result<(), HypervisorError> {
        // This does not affect a pending SError.
        let mut events = kvm_vcpu_events::default();
        events.exception.ext_dabt_pending = 1;
        self.file
            .set_vcpu_events(&events)
            .map_err(refused("abort a memory access of the guest"))
    }
}
