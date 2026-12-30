//! Access to the complete state of a vCPU.
//!
//! KVM lists the registers of a vCPU, and allows them to be written in the same order.

use kvm_bindings::{
    KVM_MP_STATE_RUNNABLE, KVM_MP_STATE_STOPPED, RegList, kvm_mp_state, kvm_vcpu_events,
};
use kvm_ioctls::VcpuFd;

use super::super::refused;
use super::super::vcpu::KvmVcpu;
use super::vcpu::{unusable, write_register};
use crate::vcpu_state::{Register, RunState, SystemError};
use crate::{HypervisorError, RegisterId, VcpuAvailability, VcpuState};

/// The size of the largest register that KVM supports, in bytes.
const MAX_REGISTER_SIZE: usize = 256;

/// The number of registers for which the first request has space. This is the maximum of
/// [`RegList`]. A vCPU has fewer, also with SVE, which replaces 32 registers with 50 others.
const EXPECTED_REGISTERS: usize = 500;

impl KvmVcpu {
    /// Returns the state of the vCPU.
    pub(in crate::kvm) fn read_state(&self) -> Result<VcpuState, HypervisorError> {
        let vcpu = &self.file;
        let run_state = vcpu
            .get_mp_state()
            .map_err(refused("read the run state of a vCPU"))?;
        let events = vcpu
            .get_vcpu_events()
            .map_err(refused("read the pending events of a vCPU"))?;
        let ids = register_ids(vcpu)?.into_iter();
        let counters = [RegisterId::VIRTUAL_COUNTER, RegisterId::PHYSICAL_COUNTER];
        let registers = ids
            .filter(|id| !counters.contains(id))
            .map(|id| read_register(vcpu, id));
        Ok(VcpuState {
            run_state: match run_state.mp_state {
                _ if self.details.availability == VcpuAvailability::Withheld => {
                    RunState::PoweredOff
                }
                KVM_MP_STATE_RUNNABLE => RunState::Running,
                KVM_MP_STATE_STOPPED => RunState::PoweredOff,
                _ => return Err(HypervisorError::InvalidState { part: "run state" }),
            },
            registers: registers.collect::<Result<_, _>>()?,
            system_error: system_error(&events),
        })
    }

    /// Writes a state to the vCPU.
    pub(in crate::kvm) fn write_state(&self, state: &VcpuState) -> Result<(), HypervisorError> {
        let vcpu = &self.file;
        // The initialisation also removes the guest memory from the caches. A rebooted guest starts
        // without caches, and would otherwise read outdated memory.
        vcpu.vcpu_init(&self.machine.details.target())
            .map_err(refused("initialise a vCPU"))?;
        for register in &state.registers {
            write_saved_register(vcpu, register)?;
        }
        vcpu.set_vcpu_events(&pending_events(state.system_error))
            .map_err(refused("write the pending events of a vCPU"))?;
        self.write_run_state(match self.details.availability {
            VcpuAvailability::Withheld => RunState::Running,
            VcpuAvailability::Available => state.run_state,
        })
    }

    /// Withholds the vCPU from the guest, or makes it available again.
    ///
    /// The response of KVM to the PSCI call `CPU_ON` depends only on the run state. For a vCPU that
    /// is already running, the response is the error `ALREADY_ON`, without any change of the vCPU.
    /// KVM sets the registers when the guest starts the vCPU, so only the run state matters here.
    pub(in crate::kvm) fn change_availability(
        &mut self,
        availability: VcpuAvailability,
    ) -> Result<(), HypervisorError> {
        self.write_run_state(match availability {
            VcpuAvailability::Withheld => RunState::Running,
            VcpuAvailability::Available => RunState::PoweredOff,
        })?;
        self.details.availability = availability;
        Ok(())
    }

    /// Writes the run state to KVM.
    fn write_run_state(&self, run_state: RunState) -> Result<(), HypervisorError> {
        let run_state = kvm_mp_state {
            mp_state: match run_state {
                RunState::Running => KVM_MP_STATE_RUNNABLE,
                RunState::PoweredOff => KVM_MP_STATE_STOPPED,
            },
        };
        self.file
            .set_mp_state(run_state)
            .map_err(refused("write the run state of a vCPU"))
    }
}

/// Reads a register of any size.
fn read_register(vcpu: &VcpuFd, id: RegisterId) -> Result<Register, HypervisorError> {
    let mut value = [0; MAX_REGISTER_SIZE];
    let size = vcpu.get_one_reg(id.number(), &mut value).ok();
    let value = size.and_then(|size| value.get(..size));
    Ok(Register {
        id,
        value: value.ok_or_else(|| unusable("read", id))?.into(),
    })
}

/// Writes a register. The vector lengths are constant since the initialisation of the vCPU, so this
/// function only compares them.
fn write_saved_register(vcpu: &VcpuFd, register: &Register) -> Result<(), HypervisorError> {
    if register.id != RegisterId::VECTOR_LENGTHS {
        return write_register(vcpu, register.id, register.value.as_bytes());
    }
    if read_register(vcpu, register.id)?.value == register.value {
        Ok(())
    } else {
        let part = "vector lengths of SVE, which differ from those of the host";
        Err(HypervisorError::InvalidState { part })
    }
}

/// Converts the pending error from the structure of KVM.
fn system_error(events: &kvm_vcpu_events) -> Option<SystemError> {
    let exception = events.exception;
    (exception.serror_pending != 0).then_some(SystemError {
        syndrome: (exception.serror_has_esr != 0).then_some(exception.serror_esr),
    })
}

/// Converts the pending error to the structure of KVM.
fn pending_events(error: Option<SystemError>) -> kvm_vcpu_events {
    let mut events = kvm_vcpu_events::default();
    if let Some(SystemError { syndrome }) = error {
        events.exception.serror_pending = 1;
        events.exception.serror_has_esr = syndrome.is_some().into();
        events.exception.serror_esr = syndrome.unwrap_or(0);
    }
    events
}

/// Returns the IDs of all registers of a vCPU, in the order in which KVM accepts them.
fn register_ids(vcpu: &VcpuFd) -> Result<Vec<RegisterId>, HypervisorError> {
    let action = "list the registers of a vCPU";
    let mut capacity = EXPECTED_REGISTERS;
    loop {
        let mut list = RegList::new(capacity).map_err(|_| HypervisorError::Refused {
            action,
            source: std::io::ErrorKind::OutOfMemory.into(),
        })?;
        match vcpu.get_reg_list(&mut list) {
            Ok(()) => {
                return Ok(list
                    .as_slice()
                    .iter()
                    .copied()
                    .map(RegisterId::new)
                    .collect());
            }
            // The request returns the number of registers. This number is constant for a vCPU, so
            // the second request succeeds.
            Err(error) if error.errno() == libc::E2BIG && capacity == EXPECTED_REGISTERS => {
                let count = usize::try_from(list.as_fam_struct_ref().n);
                capacity = count.unwrap_or(EXPECTED_REGISTERS);
            }
            Err(error) => return Err(refused(action)(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_error_is_converted_without_loss() {
        let errors = [None, Some(None), Some(Some(0x1ff))];
        for error in errors.map(|error| error.map(|syndrome| SystemError { syndrome })) {
            assert_eq!(system_error(&pending_events(error)), error);
        }
    }
}
