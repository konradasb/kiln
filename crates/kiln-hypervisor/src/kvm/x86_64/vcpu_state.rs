//! The complete state of a vCPU.
//!
//! The state after a processor reset consists of many registers, and depends on the processor
//! model. This module therefore contains no reset values. A reset restores the state that KVM
//! reported for the new vCPU.
//!
//! The state can also be saved and restored in another process. The saved format has readable names
//! for the fields that are useful for debugging, and contains the other parts as raw bytes in the
//! format of the processor.

mod events;
mod model_registers;
mod nested_guest;

use std::ops::RangeInclusive;

use kiln_units::HexBytes;
use kvm_bindings::{kvm_debugregs, kvm_lapic_state, kvm_mp_state, kvm_xcr, kvm_xcrs, kvm_xsave};
use kvm_ioctls::VcpuFd;
use serde::{Deserialize, Serialize};
use zerocopy::{FromBytes, IntoBytes};

use super::refused;
use super::registers::{
    general_registers, set_general_registers, set_system_registers, system_registers,
};
use crate::{
    ARCH_CAPABILITIES, ExtendedRegisters, GeneralRegisters, HypervisorError, MICROCODE_REVISION,
    ModelRegister, SystemRegisters,
};
use events::PendingEvents;
use nested_guest::NestedGuest;

/// The state of a stopped vCPU, without its clock.
///
/// The state can be from an untrusted source. KVM rejects states that are impossible for a
/// processor. All other invalid states affect only the guest.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VcpuState {
    /// The run state.
    run_state: RunState,
    /// The general registers.
    general: GeneralRegisters,
    /// The segment and control registers.
    system: SystemRegisters,
    /// The floating-point and vector registers, in the format of the instruction `xsave`.
    extended: HexBytes,
    /// The register XCR0, which selects the enabled extended registers.
    extended_control: u64,
    /// The debug registers.
    debug: DebugRegisters,
    /// The registers of the local APIC.
    local_apic: HexBytes,
    /// The model-specific registers, without the registers of the clock.
    model: Vec<ModelRegister>,
    /// The state of nested virtualisation, if the guest uses it.
    nested_guest: Option<NestedGuest>,
    /// The pending exceptions and interrupts.
    events: PendingEvents,
}

/// The run state of a vCPU.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum RunState {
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

/// The run states with their numbers in KVM.
const RUN_STATES: [(RunState, u32); 5] = [
    (RunState::Running, kvm_bindings::KVM_MP_STATE_RUNNABLE),
    (
        RunState::NeverStarted,
        kvm_bindings::KVM_MP_STATE_UNINITIALIZED,
    ),
    (RunState::Reset, kvm_bindings::KVM_MP_STATE_INIT_RECEIVED),
    (RunState::Starting, kvm_bindings::KVM_MP_STATE_SIPI_RECEIVED),
    (RunState::Halted, kvm_bindings::KVM_MP_STATE_HALTED),
];

/// The debug registers.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct DebugRegisters {
    /// The registers DR0 to DR3, which contain the breakpoint addresses.
    addresses: [u64; 4],
    /// The debug status register.
    dr6: u64,
    /// The debug control register.
    dr7: u64,
}

impl VcpuState {
    /// Reads the state of a vCPU with these model-specific registers.
    pub(in crate::kvm) fn read(
        vcpu: &VcpuFd,
        model_registers: &[u32],
    ) -> Result<Self, HypervisorError> {
        let action = "read the state of a vCPU";
        // Read the run state first, because this request processes pending INIT and SIPI signals of
        // other vCPUs.
        let run_state = vcpu.get_mp_state().map_err(refused(action))?;
        let extended = extended_registers(vcpu)?;
        let debug = vcpu.get_debug_regs().map_err(refused(action))?;
        let local_apic = vcpu.get_lapic().map_err(refused(action))?;
        Ok(Self {
            run_state: RunState::from_number(run_state.mp_state)?,
            general: general_registers(vcpu)?,
            system: system_registers(vcpu)?,
            extended: extended.area[..].into(),
            extended_control: extended.control,
            debug: DebugRegisters {
                addresses: debug.db,
                dr6: debug.dr6,
                dr7: debug.dr7,
            },
            local_apic: local_apic.as_bytes().into(),
            model: model_registers::read(vcpu, model_registers)?,
            nested_guest: NestedGuest::read(vcpu)?,
            events: PendingEvents::read(vcpu)?,
        })
    }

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

    /// Writes the state to a vCPU, and synchronises its TSC with the VM. The order of the requests
    /// follows from the dependencies between the parts.
    pub(in crate::kvm) fn write(&self, vcpu: &VcpuFd) -> Result<(), HypervisorError> {
        let action = "write the state of a vCPU";
        // The sizes must match the structures of KVM.
        let local_apic = kvm_lapic_state::read_from_bytes(self.local_apic.as_bytes())
            .map_err(|_| invalid("local APIC"))?;

        // This request processes pending INIT and SIPI signals of other vCPUs. Otherwise, they
        // would modify the new state.
        vcpu.get_mp_state().map_err(refused(action))?;
        nested_guest::leave(vcpu)?;
        if model_registers::has_asynchronous_page_faults(vcpu) {
            // The vCPU may be waiting for missing memory. KVM records this wait separately from the
            // run state, and forgets the memory when the register is cleared. The vCPU would then
            // wait forever. INIT ends the wait, and this request processes it.
            events::signal_init(vcpu)?;
            vcpu.get_mp_state().map_err(refused(action))?;
        }
        let run_state = kvm_mp_state {
            mp_state: self.run_state.number(),
        };
        vcpu.set_mp_state(run_state).map_err(refused(action))?;
        // This request discards pending exceptions.
        set_general_registers(vcpu, &self.general)?;
        reset_page_table_root(vcpu, &self.system)?;
        set_system_registers(vcpu, &self.system)?;
        set_extended_registers(vcpu, self.extended.as_bytes())?;
        vcpu.set_xcrs(&self.extended_control())
            .map_err(refused(action))?;
        vcpu.set_debug_regs(&self.debug.to_kvm())
            .map_err(refused(action))?;
        // The local APIC depends on the APIC base address in the system registers.
        vcpu.set_lapic(&local_apic).map_err(refused(action))?;
        model_registers::write(vcpu, &self.model)?;
        // Nested virtualisation depends on its capabilities in the model-specific registers.
        if let Some(nested_guest) = &self.nested_guest {
            nested_guest.write(vcpu)?;
        }
        self.events.write(vcpu)
    }

    /// Converts the register XCR0 to the structure of KVM.
    fn extended_control(&self) -> kvm_xcrs {
        let mut registers = kvm_xcrs {
            nr_xcrs: 1,
            ..Default::default()
        };
        registers.xcrs[0] = kvm_xcr {
            value: self.extended_control,
            ..Default::default()
        };
        registers
    }
}

/// Forces KVM to load the root of its page tables again, before the vCPU receives `registers`.
///
/// After a guest crash on an AMD processor, KVM appears to lose the root of the page tables for the
/// guest memory. KVM loads the root again only after a change of a paging register of the guest. If
/// the guest crashed before it enabled paging, a reset does not change these registers. The first
/// memory access of the guest would then fault endlessly.
fn reset_page_table_root(
    vcpu: &VcpuFd,
    registers: &SystemRegisters,
) -> Result<(), HypervisorError> {
    /// The lowest address bit in CR3.
    const ANOTHER_PAGE: u64 = 1 << 12;
    let mut others = *registers;
    others.cr3 ^= ANOTHER_PAGE;
    set_system_registers(vcpu, &others)
}

impl RunState {
    /// Returns the state with this number.
    fn from_number(number: u32) -> Result<Self, HypervisorError> {
        let mut states = RUN_STATES.into_iter();
        let state = states.find(|(_, known)| *known == number);
        state
            .map(|(state, _)| state)
            .ok_or(HypervisorError::InvalidState { part: "run state" })
    }

    /// Returns the number of the state.
    fn number(self) -> u32 {
        let mut states = RUN_STATES.into_iter();
        let state = states.find(|(state, _)| *state == self);
        // The list contains all states.
        state.map_or(kvm_bindings::KVM_MP_STATE_RUNNABLE, |(_, number)| number)
    }
}

impl DebugRegisters {
    /// Converts the registers to the structure of KVM.
    fn to_kvm(self) -> kvm_debugregs {
        kvm_debugregs {
            db: self.addresses,
            dr6: self.dr6,
            dr7: self.dr7,
            ..Default::default()
        }
    }
}

/// Reads the floating-point and vector registers.
pub(super) fn extended_registers(vcpu: &VcpuFd) -> Result<ExtendedRegisters, HypervisorError> {
    let action = "read the extended registers";
    let values = vcpu.get_xsave().map_err(refused(action))?;
    let control = vcpu.get_xcrs().map_err(refused(action))?;
    Ok(ExtendedRegisters {
        // Only one extended control register exists.
        control: control.xcrs[0].value,
        area: values.as_bytes().to_vec(),
    })
}

/// Writes the floating-point and vector registers.
#[expect(unsafe_code, reason = "the size of the registers can vary")]
pub(super) fn set_extended_registers(vcpu: &VcpuFd, area: &[u8]) -> Result<(), HypervisorError> {
    // The size must match the structure of KVM.
    let registers = kvm_xsave::read_from_bytes(area).map_err(|_| invalid("extended registers"))?;
    // SAFETY: KVM reads exactly the size of the structure. KVM would read more bytes only if this
    // process had requested the permission for larger guest registers
    // (`ARCH_REQ_XCOMP_GUEST_PERM`), which Kiln never does.
    unsafe { vcpu.set_xsave(&registers) }.map_err(refused("write the extended registers"))
}

/// Creates the error for an invalid part of a state.
fn invalid(part: &'static str) -> HypervisorError {
    HypervisorError::InvalidState { part }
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

    #[test]
    fn run_states_match_their_numbers() {
        for (state, number) in RUN_STATES {
            assert_eq!(state.number(), number);
            assert_eq!(RunState::from_number(number).unwrap(), state);
        }
        RunState::from_number(77).unwrap_err();
    }
}
