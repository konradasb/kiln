//! The parts of a vCPU that exist only on x86-64.

use std::cell::Cell;

use kvm_bindings::{KVM_MP_STATE_UNINITIALIZED, kvm_mp_state};
use kvm_ioctls::{Cap, VcpuFd};

use super::super::refused;
use super::super::vcpu::KvmVcpu;
use super::hyper_v;
use super::registers;
use super::vcpu_clock::{self, CounterScale};
use super::vcpu_state;
use crate::{
    ClockReading, CpuidLeaf, ExtendedRegisters, GeneralRegisters, HypervisorError, ModelRegister,
    SystemRegisters, VcpuAvailability, VcpuClock, VcpuRegisters, VcpuState, declares_hyper_v,
};

/// The part of a KVM vCPU that depends on the architecture.
#[derive(Debug, Default)]
pub(in crate::kvm) struct VcpuDetails {
    /// The scaling of the TSC, if its frequency differs from the host.
    counter_scale: Option<CounterScale>,
    /// Whether the vCPU has the Hyper-V interface, and therefore more registers.
    has_hyper_v: Cell<bool>,
}

impl KvmVcpu {
    /// Returns the clock of the vCPU at the instant `at`.
    pub(in crate::kvm) fn read_clock(
        &self,
        at: &ClockReading,
    ) -> Result<VcpuClock, HypervisorError> {
        vcpu_clock::read(&self.file, self.details.counter_scale, at)
    }

    /// Sets the clock of the vCPU, so that it had the value `clock` at the instant `at`.
    pub(in crate::kvm) fn write_clock(
        &self,
        clock: &VcpuClock,
        at: &ClockReading,
    ) -> Result<(), HypervisorError> {
        vcpu_clock::write(&self.file, self.details.counter_scale, clock, at)
    }

    /// Returns the state of the vCPU.
    pub(in crate::kvm) fn read_state(&self) -> Result<VcpuState, HypervisorError> {
        let listed = &self.machine.details.model_register_indexes;
        if self.details.has_hyper_v.get() {
            vcpu_state::read(&self.file, &hyper_v::with_unlisted_registers(listed))
        } else {
            vcpu_state::read(&self.file, listed)
        }
    }

    /// Writes a state to the vCPU.
    pub(in crate::kvm) fn write_state(&self, state: &VcpuState) -> Result<(), HypervisorError> {
        vcpu_state::write(&self.file, state)
    }

    /// Withholds the vCPU from the guest, which needs no action, or lets it wait for a start by the
    /// guest.
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "the method for aarch64 changes the vCPU, and has the same signature"
    )]
    pub(in crate::kvm) fn change_availability(
        &mut self,
        availability: VcpuAvailability,
    ) -> Result<(), HypervisorError> {
        if availability == VcpuAvailability::Withheld {
            return Ok(());
        }
        let action = "make a vCPU available to the guest";
        // This request processes the interrupts that the vCPU has received while it was withheld.
        self.file.get_mp_state().map_err(refused(action))?;
        let waiting = kvm_mp_state {
            mp_state: KVM_MP_STATE_UNINITIALIZED,
        };
        self.file.set_mp_state(waiting).map_err(refused(action))
    }

    /// Returns the scale for a TSC with this frequency, or `None` if the difference from the host
    /// is negligible.
    ///
    /// # Errors
    ///
    /// Fails if KVM cannot scale the TSC, or does not know the frequency of the host.
    fn counter_scale_for(&self, khz: u32) -> Result<Option<CounterScale>, HypervisorError> {
        let scale = CounterScale {
            guest_khz: khz,
            host_khz: self.tsc_khz()?,
        };
        if scale.is_negligible() {
            return Ok(None);
        }
        // Without this capability, KVM would adjust the TSC at each guest entry, so the TSC would
        // jump.
        if !self.machine.file.check_extension(Cap::TscControl) {
            return Err(HypervisorError::CounterFrequency {
                guest_khz: scale.guest_khz,
                host_khz: scale.host_khz,
            });
        }
        Ok(Some(scale))
    }
}

/// Informs the guest that the vCPU was paused.
pub(in crate::kvm) fn report_pause(vcpu: &VcpuFd) {
    // The call fails if the guest does not use the KVM clock. The notification is not necessary in
    // this case.
    let _ = vcpu.kvmclock_ctrl();
}

impl VcpuRegisters for KvmVcpu {
    fn set_cpuid(&self, leaves: &[CpuidLeaf]) -> Result<(), HypervisorError> {
        super::set_cpuid(&self.file, leaves)?;
        if declares_hyper_v(leaves) {
            hyper_v::enable(&self.file)?;
            self.details.has_hyper_v.set(true);
        }
        Ok(())
    }

    fn check_tsc_khz(&self, khz: u32) -> Result<(), HypervisorError> {
        self.counter_scale_for(khz).map(drop)
    }

    fn set_tsc_khz(&mut self, khz: u32) -> Result<(), HypervisorError> {
        let Some(scale) = self.counter_scale_for(khz)? else {
            return Ok(());
        };
        self.file
            .set_tsc_khz(khz)
            .map_err(refused("set the frequency of the time stamp counter"))?;
        self.details.counter_scale = Some(scale);
        Ok(())
    }

    fn tsc_khz(&self) -> Result<u32, HypervisorError> {
        self.file
            .get_tsc_khz()
            .map_err(refused("read the frequency of the time stamp counter"))
    }

    fn model_registers(&self, indexes: &[u32]) -> Result<Vec<ModelRegister>, HypervisorError> {
        super::model_registers(&self.file, indexes)
    }

    fn set_model_registers(&self, registers: &[ModelRegister]) -> Result<(), HypervisorError> {
        super::set_model_registers(&self.file, registers)
    }

    fn general_registers(&self) -> Result<GeneralRegisters, HypervisorError> {
        registers::general_registers(&self.file)
    }

    fn set_general_registers(&self, registers: &GeneralRegisters) -> Result<(), HypervisorError> {
        registers::set_general_registers(&self.file, registers)
    }

    fn system_registers(&self) -> Result<SystemRegisters, HypervisorError> {
        registers::system_registers(&self.file)
    }

    fn set_system_registers(&self, registers: &SystemRegisters) -> Result<(), HypervisorError> {
        registers::set_system_registers(&self.file, registers)
    }

    fn extended_registers(&self) -> Result<ExtendedRegisters, HypervisorError> {
        vcpu_state::extended_registers(&self.file)
    }

    fn set_extended_registers(&self, area: &[u8]) -> Result<(), HypervisorError> {
        vcpu_state::set_extended_registers(&self.file, area)
    }
}
