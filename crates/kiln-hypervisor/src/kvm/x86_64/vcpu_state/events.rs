//! The pending exceptions and interrupts of a vCPU.

use kvm_bindings::{
    KVM_VCPUEVENT_VALID_NMI_PENDING, KVM_VCPUEVENT_VALID_SHADOW, KVM_VCPUEVENT_VALID_SMM,
    kvm_vcpu_events, kvm_vcpu_events__bindgen_ty_1, kvm_vcpu_events__bindgen_ty_2,
    kvm_vcpu_events__bindgen_ty_3, kvm_vcpu_events__bindgen_ty_4,
};
use kvm_ioctls::VcpuFd;
use serde::{Deserialize, Serialize};

use super::refused;
use crate::HypervisorError;

/// The pending exceptions and interrupts. The values are the values of KVM. Most of them are flags.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PendingEvents {
    /// The exception.
    exception: Exception,
    /// The maskable interrupt.
    interrupt: Interrupt,
    /// The non-maskable interrupt (NMI).
    non_maskable: NonMaskableInterrupt,
    /// The system management mode (SMM).
    system_management: SystemManagement,
}

/// An exception.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Exception {
    /// Whether the exception will be delivered at the next guest entry.
    injected: u8,
    /// The vector number.
    vector: u8,
    /// Whether the exception has an error code.
    has_error_code: u8,
    /// The error code.
    error_code: u32,
}

/// A maskable interrupt.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Interrupt {
    /// Whether the interrupt will be delivered at the next guest entry.
    injected: u8,
    /// The vector number.
    vector: u8,
    /// Whether an instruction caused the interrupt.
    soft: u8,
    /// Whether the last instruction delays interrupts until after the next instruction.
    shadow: u8,
}

/// A non-maskable interrupt.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct NonMaskableInterrupt {
    /// Whether the NMI will be delivered at the next guest entry.
    injected: u8,
    /// The number of pending NMIs.
    pending: u8,
    /// Whether NMIs are blocked, because the guest is handling one.
    masked: u8,
}

/// The state of the system management mode, which is entered by a system management interrupt
/// (SMI).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct SystemManagement {
    /// Whether the vCPU is in this mode.
    active: u8,
    /// Whether an SMI is pending.
    pending: u8,
    /// Whether the vCPU entered the mode while it handled an NMI.
    inside_non_maskable: u8,
    /// Whether another vCPU has requested a reset in the meantime.
    latched_reset: u8,
}

/// Sends the signal INIT to a vCPU, as another vCPU would do. The next request for the run state
/// processes it.
pub(super) fn signal_init(vcpu: &VcpuFd) -> Result<(), HypervisorError> {
    let mut events = PendingEvents::read(vcpu)?;
    // INIT remains pending in the system management mode.
    events.system_management = SystemManagement {
        active: 0,
        pending: 0,
        inside_non_maskable: 0,
        latched_reset: 1,
    };
    events.write(vcpu)
}

impl PendingEvents {
    /// Reads the events of a vCPU. The caller should do this last, because other requests can
    /// change the events.
    pub(super) fn read(vcpu: &VcpuFd) -> Result<Self, HypervisorError> {
        let events = vcpu
            .get_vcpu_events()
            .map_err(refused("read the events of a vCPU"))?;
        Ok(Self::from_kvm(&events))
    }

    /// Writes the events to a vCPU.
    pub(super) fn write(&self, vcpu: &VcpuFd) -> Result<(), HypervisorError> {
        vcpu.set_vcpu_events(&self.to_kvm())
            .map_err(refused("write the events of a vCPU"))
    }

    /// Converts the events from the structure of KVM.
    fn from_kvm(events: &kvm_vcpu_events) -> Self {
        Self {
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
    fn to_kvm(self) -> kvm_vcpu_events {
        kvm_vcpu_events {
            exception: kvm_vcpu_events__bindgen_ty_1 {
                injected: self.exception.injected,
                nr: self.exception.vector,
                has_error_code: self.exception.has_error_code,
                error_code: self.exception.error_code,
                ..Default::default()
            },
            interrupt: kvm_vcpu_events__bindgen_ty_2 {
                injected: self.interrupt.injected,
                nr: self.interrupt.vector,
                soft: self.interrupt.soft,
                shadow: self.interrupt.shadow,
            },
            nmi: kvm_vcpu_events__bindgen_ty_3 {
                injected: self.non_maskable.injected,
                pending: self.non_maskable.pending,
                masked: self.non_maskable.masked,
                ..Default::default()
            },
            smi: kvm_vcpu_events__bindgen_ty_4 {
                smm: self.system_management.active,
                pending: self.system_management.pending,
                smm_inside_nmi: self.system_management.inside_non_maskable,
                latched_init: self.system_management.latched_reset,
            },
            // KVM ignores these fields if the flags are not set.
            flags: KVM_VCPUEVENT_VALID_NMI_PENDING
                | KVM_VCPUEVENT_VALID_SHADOW
                | KVM_VCPUEVENT_VALID_SMM,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_conversions_are_lossless() {
        let mut events = PendingEvents::from_kvm(&kvm_vcpu_events::default()).to_kvm();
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
        assert_eq!(PendingEvents::from_kvm(&events).to_kvm(), events);
    }
}
