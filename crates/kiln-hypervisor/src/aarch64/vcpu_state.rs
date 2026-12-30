//! The complete state of a vCPU.
//!
//! The state is a list of registers with the IDs that KVM uses, which encode the names of the
//! architecture. The list has every register that the hypervisor knows, so Kiln does not have to
//! know the registers of each processor.

use kiln_units::HexBytes;
use serde::{Deserialize, Serialize};

use crate::RegisterId;

/// The state of a stopped vCPU, without its counters.
///
/// The state can be from an untrusted source. The hypervisor rejects registers and values that
/// are impossible for a processor. All other invalid states affect only the guest.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VcpuState {
    /// The run state.
    pub run_state: RunState,
    /// The registers, in the order in which the hypervisor accepts them.
    pub registers: Vec<Register>,
    /// The pending system error, if there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_error: Option<SystemError>,
}

/// The run state of a vCPU.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunState {
    /// The vCPU executes instructions, or waits for an interrupt.
    Running,
    /// The vCPU waits until another vCPU starts it through PSCI.
    PoweredOff,
}

/// A register and its value.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Register {
    /// The ID.
    pub id: RegisterId,
    /// The value, in little-endian byte order.
    pub value: HexBytes,
}

/// A pending system error (`SError`): an exception that no instruction of the guest caused.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SystemError {
    /// The syndrome of the error, if the hypervisor specifies it.
    pub syndrome: Option<u64>,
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
}
