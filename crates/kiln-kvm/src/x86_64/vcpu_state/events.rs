//! Access to the pending exceptions and interrupts of a vCPU.

use kiln_hypervisor::HypervisorError;
use kiln_hypervisor::vcpu_state::{
    Exception, Interrupt, NonMaskableInterrupt, PendingEvents, SystemManagement,
};
use kvm_bindings::{
    KVM_VCPUEVENT_VALID_NMI_PENDING, KVM_VCPUEVENT_VALID_SHADOW, KVM_VCPUEVENT_VALID_SMM,
    kvm_vcpu_events, kvm_vcpu_events__bindgen_ty_1, kvm_vcpu_events__bindgen_ty_2,
    kvm_vcpu_events__bindgen_ty_3, kvm_vcpu_events__bindgen_ty_4,
};
use kvm_ioctls::VcpuFd;

use super::refused;

/// Sends the signal INIT to a vCPU, as another vCPU would do. The next request for the run state
/// processes it.
pub(super) fn signal_init(vcpu: &VcpuFd) -> Result<(), HypervisorError> {
    let mut events = read(vcpu)?;
    // INIT remains pending in the system management mode.
    events.system_management = SystemManagement {
        active: 0,
        pending: 0,
        inside_non_maskable: 0,
        latched_reset: 1,
    };
    write(vcpu, &events)
}

/// Reads the events of a vCPU. The caller should do this last, because other requests can
/// change the events.
pub(crate) fn read(vcpu: &VcpuFd) -> Result<PendingEvents, HypervisorError> {
    let events = vcpu
        .get_vcpu_events()
        .map_err(refused("read the events of a vCPU"))?;
    Ok(from_kvm(&events))
}

/// Writes the events to a vCPU.
pub(super) fn write(vcpu: &VcpuFd, events: &PendingEvents) -> Result<(), HypervisorError> {
    vcpu.set_vcpu_events(&to_kvm(events))
        .map_err(refused("write the events of a vCPU"))
}

/// Converts the events from the structure of KVM.
fn from_kvm(events: &kvm_vcpu_events) -> PendingEvents {
    PendingEvents {
        exception: Exception {
            // KVM distinguishes between the two only if a capability is enabled, which Kiln
            // does not use.
            injected: events.exception.injected | events.exception.pending,
            vector: events.exception.nr,
            has_error_code: events.exception.has_error_code,
            error_code: events.exception.error_code,
        },
        interrupt: Interrupt {
            injected: events.interrupt.injected,
            vector: events.interrupt.nr,
            soft: events.interrupt.soft,
            shadow: events.interrupt.shadow,
        },
        non_maskable: NonMaskableInterrupt {
            injected: events.nmi.injected,
            pending: events.nmi.pending,
            masked: events.nmi.masked,
        },
        system_management: SystemManagement {
            active: events.smi.smm,
            pending: events.smi.pending,
            inside_non_maskable: events.smi.smm_inside_nmi,
            latched_reset: events.smi.latched_init,
        },
    }
}

/// Converts the events to the structure of KVM.
fn to_kvm(events: &PendingEvents) -> kvm_vcpu_events {
    kvm_vcpu_events {
        exception: kvm_vcpu_events__bindgen_ty_1 {
            injected: events.exception.injected,
            nr: events.exception.vector,
            has_error_code: events.exception.has_error_code,
            error_code: events.exception.error_code,
            ..Default::default()
        },
        interrupt: kvm_vcpu_events__bindgen_ty_2 {
            injected: events.interrupt.injected,
            nr: events.interrupt.vector,
            soft: events.interrupt.soft,
            shadow: events.interrupt.shadow,
        },
        nmi: kvm_vcpu_events__bindgen_ty_3 {
            injected: events.non_maskable.injected,
            pending: events.non_maskable.pending,
            masked: events.non_maskable.masked,
            ..Default::default()
        },
        smi: kvm_vcpu_events__bindgen_ty_4 {
            smm: events.system_management.active,
            pending: events.system_management.pending,
            smm_inside_nmi: events.system_management.inside_non_maskable,
            latched_init: events.system_management.latched_reset,
        },
        // KVM ignores these fields if the flags are not set.
        flags: KVM_VCPUEVENT_VALID_NMI_PENDING
            | KVM_VCPUEVENT_VALID_SHADOW
            | KVM_VCPUEVENT_VALID_SMM,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_conversions_are_lossless() {
        let mut events = to_kvm(&from_kvm(&kvm_vcpu_events::default()));
        events.exception.injected = 1;
        events.exception.nr = 2;
        events.exception.has_error_code = 3;
        events.exception.error_code = 4;
        events.interrupt.injected = 5;
        events.interrupt.nr = 6;
        events.interrupt.soft = 7;
        events.interrupt.shadow = 8;
        events.nmi.injected = 9;
        events.nmi.pending = 10;
        events.nmi.masked = 11;
        events.smi.smm = 12;
        events.smi.pending = 13;
        events.smi.smm_inside_nmi = 14;
        events.smi.latched_init = 15;
        assert_eq!(to_kvm(&from_kvm(&events)), events);
    }
}
