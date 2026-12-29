//! The complete state of a vCPU.
//!
//! KVM lists the registers of a vCPU, and allows them to be written in the same order. The state
//! consists of this list, so Kiln does not have to know the registers of each processor.

use kiln_units::HexBytes;
use kvm_bindings::{
    KVM_MP_STATE_RUNNABLE, KVM_MP_STATE_STOPPED, RegList, kvm_mp_state, kvm_vcpu_events,
};
use kvm_ioctls::VcpuFd;
use serde::{Deserialize, Serialize};

use super::super::refused;
use super::super::vcpu::KvmVcpu;
use super::vcpu::{unusable, write_register};
use crate::{HypervisorError, RegisterId, VcpuAvailability};

/// The size of the largest register that KVM supports, in bytes.
const MAX_REGISTER_SIZE: usize = 256;

/// The number of registers for which the first request has space. This is the maximum of
/// [`RegList`]. A vCPU has fewer, also with SVE, which replaces 32 registers with 50 others.
const EXPECTED_REGISTERS: usize = 500;

/// The state of a stopped vCPU, without its counters.
///
/// The state can be from an untrusted source. KVM rejects registers and values that are impossible
/// for a processor. All other invalid states affect only the guest.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VcpuState {
    /// The run state.
    run_state: RunState,
    /// The registers, in the order of KVM.
    registers: Vec<Register>,
    /// The pending system error, if there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    system_error: Option<SystemError>,
}

/// The run state of a vCPU.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum RunState {
    /// The vCPU executes instructions, or waits for an interrupt.
    Running,
    /// The vCPU waits until another vCPU starts it through PSCI.
    PoweredOff,
}

/// A register and its value.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Register {
    /// The ID.
    id: RegisterId,
    /// The value, in little-endian byte order.
    value: HexBytes,
}

/// A pending system error (`SError`): an exception that no instruction of the guest caused.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct SystemError {
    /// The syndrome of the error, if KVM specifies it.
    syndrome: Option<u64>,
}

impl VcpuState {
    /// Returns the value of a 64-bit register, if the state contains the register.
    #[must_use]
    pub fn register(&self, id: RegisterId) -> Option<u64> {
        let register = self.registers.iter().find(|register| register.id == id)?;
        let value = register.value.as_bytes().try_into().ok()?;
        Some(u64::from_le_bytes(value))
    }

    /// Returns whether the vCPU has the scalable vector extension (SVE).
    #[must_use]
    pub fn has_scalable_vectors(&self) -> bool {
        let mut registers = self.registers.iter();
        registers.any(|register| register.id == RegisterId::VECTOR_LENGTHS)
    }

    /// Takes over the registers that describe the processor and the firmware from the state of
    /// another vCPU. They are constant for a guest: KVM rejects a change of most of them after the
    /// first run of a vCPU.
    pub fn adopt_processor(&mut self, other: &Self) {
        let constant = |register: &&Register| register.id.describes_processor();
        for new in other.registers.iter().filter(constant) {
            let mut registers = self.registers.iter_mut();
            if let Some(old) = registers.find(|old| old.id == new.id) {
                old.value.clone_from(&new.value);
            }
        }
    }
}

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
            .map(|id| Register::read(vcpu, id));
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
            system_error: SystemError::of(&events),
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
            register.write(vcpu)?;
        }
        vcpu.set_vcpu_events(&SystemError::to_kvm(state.system_error))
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

impl Register {
    /// Reads a register of any size.
    fn read(vcpu: &VcpuFd, id: RegisterId) -> Result<Self, HypervisorError> {
        let mut value = [0; MAX_REGISTER_SIZE];
        let size = vcpu.get_one_reg(id.number(), &mut value).ok();
        let value = size.and_then(|size| value.get(..size));
        Ok(Self {
            id,
            value: value.ok_or_else(|| unusable("read", id))?.into(),
        })
    }

    /// Writes the register. The vector lengths are constant since the initialisation of the vCPU,
    /// so this method only compares them.
    fn write(&self, vcpu: &VcpuFd) -> Result<(), HypervisorError> {
        if self.id != RegisterId::VECTOR_LENGTHS {
            return write_register(vcpu, self.id, self.value.as_bytes());
        }
        if Self::read(vcpu, self.id)?.value == self.value {
            Ok(())
        } else {
            let part = "vector lengths of SVE, which differ from those of the host";
            Err(HypervisorError::InvalidState { part })
        }
    }
}

impl SystemError {
    /// Returns the pending error in the structure of KVM.
    fn of(events: &kvm_vcpu_events) -> Option<Self> {
        let exception = events.exception;
        (exception.serror_pending != 0).then_some(Self {
            syndrome: (exception.serror_has_esr != 0).then_some(exception.serror_esr),
        })
    }

    /// Converts the pending error to the structure of KVM.
    fn to_kvm(error: Option<Self>) -> kvm_vcpu_events {
        let mut events = kvm_vcpu_events::default();
        if let Some(Self { syndrome }) = error {
            events.exception.serror_pending = 1;
            events.exception.serror_has_esr = syndrome.is_some().into();
            events.exception.serror_esr = syndrome.unwrap_or(0);
        }
        events
    }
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
    fn only_the_processor_is_adopted() {
        let state = |features: u8, control: u8| VcpuState {
            run_state: RunState::Running,
            registers: [
                (RegisterId::DEBUG_FEATURES, features),
                (RegisterId::CACHE_LEVELS, features),
                (RegisterId::SYSTEM_CONTROL, control),
            ]
            .map(|(id, value)| Register {
                id,
                value: [value; 8].as_slice().into(),
            })
            .into(),
            system_error: None,
        };
        let mut initial = state(1, 2);
        initial.adopt_processor(&state(10, 20));
        assert_eq!(initial, state(10, 2));
    }

    #[test]
    fn a_pending_error_is_converted_without_loss() {
        let errors = [None, Some(None), Some(Some(0x1ff))];
        for error in errors.map(|error| error.map(|syndrome| SystemError { syndrome })) {
            assert_eq!(SystemError::of(&SystemError::to_kvm(error)), error);
        }
    }
}
