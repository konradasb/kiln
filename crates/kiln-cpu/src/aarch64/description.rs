//! The processor of a guest in a form that can be sent to another host.

use kiln_cpu_profile::{ArmIdRegister, arm_address_bits};
use kiln_hypervisor::{HypervisorError, RegisterId, Vcpu, VcpuState};
use serde::{Deserialize, Serialize};

use super::register_id;

/// The registers that describe the processor of a guest. They are the same for all vCPUs, and
/// constant after the first one has run.
///
/// The IDs are part of the description, because another version of Kiln can know other registers.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ProcessorDescription(Vec<(RegisterId, u64)>);

impl ProcessorDescription {
    /// Reads the description from an initialised vCPU that has not run yet.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor cannot return a register.
    pub fn of_new_vcpu(vcpu: &dyn Vcpu) -> Result<Self, HypervisorError> {
        let registers = ids().map(|id| Ok((id, vcpu.register(id)?)));
        registers.collect::<Result<_, _>>().map(Self)
    }

    /// Returns the description in the state of a vCPU. Registers that the state lacks are omitted.
    #[must_use]
    pub fn of_saved_vcpu(state: &VcpuState) -> Self {
        Self(
            ids()
                .filter_map(|id| Some((id, state.register(id)?)))
                .collect(),
        )
    }

    /// Returns the size of physical addresses in bits.
    #[must_use]
    pub fn address_bits(&self) -> u32 {
        let register = self.register(register_id(ArmIdRegister::Memory0));
        arm_address_bits(register.unwrap_or_default())
    }

    /// Returns the value of a register, if the description contains it.
    pub(super) fn register(&self, id: RegisterId) -> Option<u64> {
        let mut registers = self.0.iter();
        registers.find_map(|(one, value)| (*one == id).then_some(*value))
    }
}

/// Returns the IDs of the registers in a description.
fn ids() -> impl Iterator<Item = RegisterId> {
    let features = ArmIdRegister::ALL.into_iter().map(register_id);
    [RegisterId::MAIN_ID].into_iter().chain(features)
}
