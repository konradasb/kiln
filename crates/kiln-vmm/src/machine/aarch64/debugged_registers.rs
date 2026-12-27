//! The registers of a vCPU, for a debugger of the guest.

use kiln_debugger::{Architecture, HardwareSlots, Registers};
use kiln_hypervisor::{FloatingPointRegister, HypervisorError, RegisterId, Vcpu};

use super::core_file::stack_pointer;

/// The architecture for the debugger.
pub(in crate::machine) const DEBUGGED_ARCHITECTURE: Architecture = Architecture::Aarch64;

/// Returns the ID of a register, or `None` if a debugger cannot see it. `processor_state`
/// determines the current stack pointer.
fn id_of(name: &str, processor_state: u64) -> Option<RegisterId> {
    if let Some(index) = name.strip_prefix('x') {
        return RegisterId::general(index.parse().ok()?);
    }
    Some(match name {
        "sp" => stack_pointer(processor_state),
        "pc" => RegisterId::PROGRAM_COUNTER,
        "cpsr" => RegisterId::PROCESSOR_STATE,
        "SP_EL0" => RegisterId::USER_STACK_POINTER,
        "ELR_EL1" => RegisterId::EXCEPTION_LINK,
        "SPSR_EL1" => RegisterId::SAVED_PROCESSOR_STATE,
        "ESR_EL1" => RegisterId::EXCEPTION_SYNDROME,
        "FAR_EL1" => RegisterId::FAULT_ADDRESS,
        "SCTLR_EL1" => RegisterId::SYSTEM_CONTROL,
        "TCR_EL1" => RegisterId::TRANSLATION_CONTROL,
        "TTBR0_EL1" => RegisterId::USER_PAGE_TABLE,
        "TTBR1_EL1" => RegisterId::KERNEL_PAGE_TABLE,
        "VBAR_EL1" => RegisterId::EXCEPTION_VECTORS,
        "TPIDR_EL0" => RegisterId::USER_THREAD_POINTER,
        "TPIDR_EL1" => RegisterId::KERNEL_THREAD_POINTER,
        _ => return None,
    })
}

/// Returns the floating-point register with a name, if there is one.
fn floating_point_register(name: &str) -> Option<FloatingPointRegister> {
    match name {
        "fpsr" => Some(FloatingPointRegister::Status),
        "fpcr" => Some(FloatingPointRegister::Control),
        _ => {
            let index = name.strip_prefix('v')?.parse().ok()?;
            Some(FloatingPointRegister::Vector(index))
        }
    }
}

/// Reads the registers of a vCPU.
pub(in crate::machine) fn debugged_registers(
    vcpu: &dyn Vcpu,
) -> Result<Registers, HypervisorError> {
    let processor_state = vcpu.register(RegisterId::PROCESSOR_STATE)?;
    Registers::read(DEBUGGED_ARCHITECTURE, |name| {
        if let Some(register) = floating_point_register(name) {
            return vcpu.floating_point_register(register).map(Some);
        }
        let id = id_of(name, processor_state);
        id.map(|id| vcpu.register(id).map(u128::from)).transpose()
    })
}

/// Changes the registers of a vCPU. Returns whether this is possible for all changed registers.
pub(in crate::machine) fn set_debugged_registers(
    vcpu: &dyn Vcpu,
    registers: &Registers,
) -> Result<bool, HypervisorError> {
    let old = debugged_registers(vcpu)?;
    let processor_state = registers.value("cpsr");
    for (name, value) in registers.changes_since(&old) {
        if let Some(register) = floating_point_register(name) {
            vcpu.set_floating_point_register(register, value)?;
        } else if let Some(id) = id_of(name, processor_state) {
            let Ok(value) = u64::try_from(value) else {
                return Ok(false);
            };
            vcpu.set_register(id, value)?;
        }
    }
    Ok(true)
}

/// Returns the number of hardware breakpoints of a vCPU.
pub(in crate::machine) fn hardware_slots(vcpu: &dyn Vcpu) -> HardwareSlots {
    let features = vcpu.register(RegisterId::DEBUG_FEATURES).unwrap_or(0);
    // Each field has four bits, and contains the number minus one.
    let count = |position: u32| {
        let field = features >> position & 0xf;
        usize::try_from(field).map_or(0, |field| field.saturating_add(1))
    };
    HardwareSlots::Separate {
        breakpoints: count(12),
        watchpoints: count(20),
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::*;

    #[test]
    fn every_register_of_the_debugger_has_an_id() {
        let mut ids = Vec::new();
        let read = |name| {
            if floating_point_register(name).is_none() {
                ids.push(id_of(name, 5).unwrap());
            }
            Ok::<_, Infallible>(None)
        };
        Registers::read(DEBUGGED_ARCHITECTURE, read).unwrap();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 46);
    }
}
