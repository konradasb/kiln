//! Access to the complete state of a vCPU.

mod events;
mod model_registers;
mod nested_guest;

use kiln_hypervisor::vcpu_state::{DebugRegisters, RunState};
use kiln_hypervisor::{ExtendedRegisters, HypervisorError, SystemRegisters, VcpuState};
use kvm_bindings::{kvm_debugregs, kvm_lapic_state, kvm_mp_state, kvm_xcr, kvm_xcrs, kvm_xsave};
use kvm_ioctls::VcpuFd;
use zerocopy::{FromBytes, IntoBytes};

use super::refused;
use super::registers::{
    general_registers, set_general_registers, set_system_registers, system_registers,
};
pub(super) use events::read as read_events;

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

/// Reads the state of a vCPU with these model-specific registers.
pub(super) fn read(vcpu: &VcpuFd, model_registers: &[u32]) -> Result<VcpuState, HypervisorError> {
    let action = "read the state of a vCPU";
    // Read the run state first, because this request processes pending INIT and SIPI signals of
    // other vCPUs.
    let run_state = vcpu.get_mp_state().map_err(refused(action))?;
    // For a pending exception of a nested guest, this request writes the address of a page fault to
    // CR2, or the cause of a debug exception to DR6. Both registers must be read afterwards.
    let events = events::read(vcpu)?;
    let extended = extended_registers(vcpu)?;
    let debug = vcpu.get_debug_regs().map_err(refused(action))?;
    let local_apic = vcpu.get_lapic().map_err(refused(action))?;
    Ok(VcpuState {
        run_state: run_state_of(run_state.mp_state)?,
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
        nested_guest: nested_guest::read(vcpu)?,
        events,
    })
}

/// Writes the state to a vCPU, and synchronises its TSC with the VM. The order of the requests
/// follows from the dependencies between the parts.
pub(super) fn write(vcpu: &VcpuFd, state: &VcpuState) -> Result<(), HypervisorError> {
    let action = "write the state of a vCPU";
    // The sizes must match the structures of KVM.
    let local_apic = kvm_lapic_state::read_from_bytes(state.local_apic.as_bytes())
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
        mp_state: number_of(state.run_state),
    };
    vcpu.set_mp_state(run_state).map_err(refused(action))?;
    // This request discards pending exceptions.
    set_general_registers(vcpu, &state.general)?;
    reset_page_table_root(vcpu, &state.system)?;
    set_system_registers(vcpu, &state.system)?;
    set_extended_registers(vcpu, state.extended.as_bytes())?;
    vcpu.set_xcrs(&extended_control(state.extended_control))
        .map_err(refused(action))?;
    vcpu.set_debug_regs(&debug_registers(&state.debug))
        .map_err(refused(action))?;
    // The local APIC depends on the APIC base address in the system registers.
    vcpu.set_lapic(&local_apic).map_err(refused(action))?;
    model_registers::write(vcpu, &state.model)?;
    // Nested virtualisation depends on its capabilities in the model-specific registers.
    if let Some(nested_guest) = &state.nested_guest {
        nested_guest::write(vcpu, nested_guest)?;
    }
    events::write(vcpu, &state.events)
}

/// Converts the register XCR0 to the structure of KVM.
fn extended_control(value: u64) -> kvm_xcrs {
    let mut registers = kvm_xcrs {
        nr_xcrs: 1,
        ..Default::default()
    };
    registers.xcrs[0] = kvm_xcr {
        value,
        ..Default::default()
    };
    registers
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

/// Returns the run state with this number.
fn run_state_of(number: u32) -> Result<RunState, HypervisorError> {
    let mut states = RUN_STATES.into_iter();
    let state = states.find(|(_, known)| *known == number);
    state
        .map(|(state, _)| state)
        .ok_or(HypervisorError::InvalidState { part: "run state" })
}

/// Returns the number of a run state.
fn number_of(state: RunState) -> u32 {
    let mut states = RUN_STATES.into_iter();
    let known = states.find(|(known, _)| *known == state);
    // The list contains all states.
    known.map_or(kvm_bindings::KVM_MP_STATE_RUNNABLE, |(_, number)| number)
}

/// Converts the debug registers to the structure of KVM.
fn debug_registers(registers: &DebugRegisters) -> kvm_debugregs {
    kvm_debugregs {
        db: registers.addresses,
        dr6: registers.dr6,
        dr7: registers.dr7,
        ..Default::default()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_states_match_their_numbers() {
        for (state, number) in RUN_STATES {
            assert_eq!(number_of(state), number);
            assert_eq!(run_state_of(number).unwrap(), state);
        }
        run_state_of(77).unwrap_err();
    }
}
