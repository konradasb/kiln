//! Access to the complete state of a vCPU.
//!
//! The framework cannot list the registers of a vCPU, so the state contains those that this crate
//! knows. A test compares them with all registers that the framework can read. The state has the
//! format of the state on KVM. It includes the registers of the interrupt controller that belong to
//! the vCPU, because only the thread of the vCPU can access them.

use kiln_hypervisor::vcpu_state::{Register as SavedRegister, RunState};
use kiln_hypervisor::{
    FloatingPointRegister, HypervisorError, RegisterId, VcpuRegisters, VcpuStart, VcpuState,
    vcpu_affinity,
};

use crate::registers::Register;
use crate::vcpu::FrameworkVcpu;
use crate::vcpu_states::Power;

/// The number of vector registers.
const VECTORS: u8 = 32;

impl FrameworkVcpu {
    /// Returns the state of the vCPU, which must not run.
    pub(crate) fn read_state(&self) -> Result<VcpuState, HypervisorError> {
        let states = &self.machine.vcpus;
        let run_state = match states.power(vcpu_affinity(self.index).into()) {
            Some(Power::Starting(start)) => {
                // The registers have the values of the start only after it is complete.
                self.begin(start)?;
                states.set_power(self.index, Power::On);
                RunState::Running
            }
            Some(Power::On) => RunState::Running,
            Some(Power::Off | Power::Withheld) | None => RunState::PoweredOff,
        };
        let mut registers = Vec::new();
        for register in Register::all_constant().chain(self.writable_registers()) {
            let value = match self.read(register) {
                Err(_) if register.is_optional() => continue,
                value => value?,
            };
            if let (Some(id), Some(value)) = (register.id(), value) {
                let value = value.to_le_bytes().as_slice().into();
                registers.push(SavedRegister { id, value });
            }
        }
        for (id, register, size) in floating_point_registers() {
            let value = self.floating_point_register(register)?.to_le_bytes();
            let value = value.get(..size).unwrap_or(&value).into();
            registers.push(SavedRegister { id, value });
        }
        Ok(VcpuState {
            run_state,
            registers,
            system_error: None,
        })
    }

    /// Writes a state to the vCPU, which must not run. All registers that the state does not
    /// contain have their values after a reset.
    pub(crate) fn write_state(&self, state: &VcpuState) -> Result<(), HypervisorError> {
        if state.system_error.is_some() {
            let capability = "pending system errors of a vCPU";
            return Err(HypervisorError::MissingCapability { capability });
        }
        let was_withheld = {
            let affinity = vcpu_affinity(self.index).into();
            self.machine.vcpus.power(affinity) == Some(Power::Withheld)
        };
        self.initialise(match state.run_state {
            RunState::Running => VcpuStart::Running,
            RunState::PoweredOff => VcpuStart::PoweredOff,
        })?;
        if was_withheld {
            self.machine.vcpus.set_power(self.index, Power::Withheld);
        }
        for register in &state.registers {
            self.write_saved_register(register)?;
        }
        Ok(())
    }

    /// Writes a register of a state.
    fn write_saved_register(&self, saved: &SavedRegister) -> Result<(), HypervisorError> {
        let id = saved.id;
        let bytes = saved.value.as_bytes();
        let invalid = || HypervisorError::Register {
            action: "write",
            id,
        };
        let found = floating_point_registers().find(|(found, _, _)| *found == id);
        let Some((_, register, size)) = found else {
            let value = bytes.try_into().map_err(|_| invalid())?;
            return self.set_register(id, u64::from_le_bytes(value));
        };
        if bytes.len() != size {
            return Err(invalid());
        }
        let mut value = [0; 16];
        for (target, source) in value.iter_mut().zip(bytes) {
            *target = *source;
        }
        self.set_floating_point_register(register, u128::from_le_bytes(value))
    }
}

/// Returns the registers of the floating-point unit: the ID, the register, and its size in bytes.
fn floating_point_registers() -> impl Iterator<Item = (RegisterId, FloatingPointRegister, usize)> {
    let vectors = (0..VECTORS).map(|index| {
        let register = FloatingPointRegister::Vector(index);
        (RegisterId::vector(index.into()), register, 16)
    });
    let (status, control) = (
        RegisterId::FLOATING_POINT_STATUS,
        RegisterId::FLOATING_POINT_CONTROL,
    );
    vectors.chain([
        (status, FloatingPointRegister::Status, 4),
        (control, FloatingPointRegister::Control, 4),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_register_that_changes_has_an_id() {
        for register in Register::all_writable().chain(Register::all_constant()) {
            let is_floating_point = matches!(register, Register::Core(32 | 33));
            match register.id() {
                Some(id) => assert_eq!(Register::of(id), Some(register)),
                None => assert!(is_floating_point, "{register:?}"),
            }
        }
    }
}
