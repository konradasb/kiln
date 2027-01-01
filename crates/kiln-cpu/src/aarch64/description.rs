//! The processor of a guest in a form that can be sent to another host.

use kiln_cpu_profile::{ArmIdRegister, arm_address_bits};
use kiln_hypervisor::{HypervisorError, RegisterId, Vcpu, VcpuState};
use kiln_units::ByteSize;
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

    /// Returns whether the processor can translate addresses with pages of this size.
    #[must_use]
    pub fn supports_pages_of(&self, size: ByteSize) -> bool {
        /// The position of the field `TGRAN16`, in which zero means that the size is missing.
        const PAGES_OF_16_KIB: u32 = 20;
        /// The positions of the fields `TGRAN64` and `TGRAN4`, in which a negative number means
        /// that the size is missing.
        const PAGES_OF_64_KIB: u32 = 24;
        const PAGES_OF_4_KIB: u32 = 28;
        let register = self.register(register_id(ArmIdRegister::Memory0));
        let Some(register) = register else {
            return true;
        };
        let field = |position: u32| register >> position & 0xf;
        match size.as_u64() {
            0x1000 => field(PAGES_OF_4_KIB) < 8,
            0x4000 => field(PAGES_OF_16_KIB) != 0,
            0x1_0000 => field(PAGES_OF_64_KIB) < 8,
            _ => false,
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_processor_supports_some_page_sizes() {
        for (register, expected) in [
            // An Apple M4, a Neoverse N1, and a processor with 52-bit addresses for all sizes.
            (0x0f10_0003, [true, true, false]),
            (0x0010_1122, [true, true, true]),
            (0x1020_1126, [true, true, true]),
            (0xf000_1122, [false, false, true]),
        ] {
            let id = register_id(ArmIdRegister::Memory0);
            let processor = ProcessorDescription(vec![(id, register)]);
            let sizes = [4, 16, 64].map(ByteSize::from_kib);
            let supported = sizes.map(|size| processor.supports_pages_of(size));
            assert_eq!(supported, expected, "{register:#x}");
        }
        // The description of another version of Kiln can lack the register.
        let unknown = ProcessorDescription::default();
        assert!(unknown.supports_pages_of(ByteSize::from_kib(64)));
    }
}
