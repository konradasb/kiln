//! The complete state of a vCPU.
//!
//! The state after a processor reset consists of many registers, and depends on the processor
//! model. This module therefore contains no reset values. A reset restores the state that the
//! hypervisor reported for the new vCPU.
//!
//! The state can also be saved and restored in another process. The saved format has readable names
//! for the fields that are useful for debugging, and contains the other parts as raw bytes in the
//! format of the processor.

use std::ops::RangeInclusive;

use kiln_units::HexBytes;
use serde::{Deserialize, Serialize};

pub use super::pending_events::{
    Exception, Interrupt, NonMaskableInterrupt, PendingEvents, SystemManagement,
};
use super::registers::{
    ARCH_CAPABILITIES, GeneralRegisters, MICROCODE_REVISION, ModelRegister, SystemRegisters,
};

/// The state of a stopped vCPU, without its clock.
///
/// The state can be from an untrusted source. KVM rejects states that are impossible for a
/// processor. All other invalid states affect only the guest.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VcpuState {
    /// The run state.
    pub run_state: RunState,
    /// The general registers.
    pub general: GeneralRegisters,
    /// The segment and control registers.
    pub system: SystemRegisters,
    /// The floating-point and vector registers, in the format of the instruction `xsave`.
    pub extended: HexBytes,
    /// The register XCR0, which selects the enabled extended registers.
    pub extended_control: u64,
    /// The debug registers.
    pub debug: DebugRegisters,
    /// The registers of the local APIC.
    pub local_apic: HexBytes,
    /// The model-specific registers, without the registers of the clock.
    pub model: Vec<ModelRegister>,
    /// The state of nested virtualisation, if the guest uses it.
    pub nested_guest: Option<NestedGuest>,
    /// The pending exceptions and interrupts.
    pub events: PendingEvents,
}

/// The run state of a vCPU.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunState {
    /// The vCPU executes instructions.
    Running,
    /// No other vCPU has started this vCPU yet.
    NeverStarted,
    /// Another vCPU has reset this vCPU (INIT), and has not started it yet.
    Reset,
    /// Another vCPU has just started this vCPU (SIPI).
    Starting,
    /// The vCPU waits for an interrupt.
    Halted,
}

/// The debug registers.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DebugRegisters {
    /// The registers DR0 to DR3, which contain the breakpoint addresses.
    pub addresses: [u64; 4],
    /// The debug status register.
    pub dr6: u64,
    /// The debug control register.
    pub dr7: u64,
}

/// The nested state of a vCPU in the format of KVM, which differs between Intel and AMD processors.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct NestedGuest(pub HexBytes);

impl VcpuState {
    /// Returns the general registers.
    #[must_use]
    pub fn general_registers(&self) -> &GeneralRegisters {
        &self.general
    }

    /// Returns the segment and control registers.
    #[must_use]
    pub fn system_registers(&self) -> &SystemRegisters {
        &self.system
    }

    /// Returns the value of a model-specific register, or `None` if the vCPU does not have it.
    #[must_use]
    pub fn model_register(&self, index: u32) -> Option<u64> {
        let mut registers = self.model.iter();
        let register = registers.find(|register| register.index == index);
        register.map(|register| register.value)
    }

    /// Changes the value of a model-specific register. Has no effect if the vCPU does not have it.
    pub fn set_model_register(&mut self, index: u32, value: u64) {
        let registers = self.model.iter_mut();
        for register in registers.filter(|register| register.index == index) {
            register.value = value;
        }
    }

    /// Takes over the registers that describe the processor from the state of another vCPU. They
    /// are constant for a guest: KVM rejects a change of most of them after the first run of a
    /// vCPU.
    pub fn adopt_processor(&mut self, other: &Self) {
        let constant = |register: &&ModelRegister| describes_processor(register.index);
        for register in other.model.iter().filter(constant) {
            self.set_model_register(register.index, register.value);
        }
    }
}

/// Returns whether a model-specific register describes the processor. KVM calls these registers
/// feature MSRs (`KVM_GET_MSR_FEATURE_INDEX_LIST`).
fn describes_processor(index: u32) -> bool {
    /// The capabilities of VMX, from `IA32_VMX_BASIC` to `IA32_VMX_VMFUNC`.
    const VMX: RangeInclusive<u32> = 0x480..=0x491;

    /// The registers `IA32_PLATFORM_INFO`, `IA32_PERF_CAPABILITIES`, and `DE_CFG` of AMD.
    const OTHERS: [u32; 3] = [0xce, 0x345, 0xc001_1029];

    [ARCH_CAPABILITIES, MICROCODE_REVISION].contains(&index)
        || VMX.contains(&index)
        || OTHERS.contains(&index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_constant_registers_describe_the_processor() {
        let constant = [MICROCODE_REVISION, ARCH_CAPABILITIES, 0x480, 0x491, 0x345];
        assert!(constant.into_iter().all(describes_processor));
        // `IA32_APIC_BASE`, `IA32_FEATURE_CONTROL` and `EFER`.
        let changing = [0x1b, 0x3a, 0x47f, 0x492, 0xc000_0080];
        assert!(!changing.into_iter().any(describes_processor));
    }
}
