//! The registers of a vCPU, in the order of a core file.

use kiln_core_file::{Machine, Registers};
use kiln_hypervisor::{RegisterId, VcpuState};

/// The architecture in the header of a core file.
pub(crate) const MACHINE: Machine = Machine::Aarch64;

/// The bits of the processor state for the exception level and the choice of the stack pointer.
const MODE: u64 = 0xf;
/// The mode of user space, which has only one stack pointer.
const USER_MODE: u64 = 0;
/// The bit of the mode that selects the stack pointer of the exception level.
const OWN_STACK: u64 = 1;

/// Returns the registers of a vCPU for a crash dump.
pub(in crate::machine) fn registers_of(state: &VcpuState) -> Registers {
    let value = |id| state.register(id).unwrap_or(0);
    let processor_state = value(RegisterId::PROCESSOR_STATE);
    let mut registers = [0; 34];
    for (index, register) in (0..).zip(&mut registers) {
        *register = RegisterId::general(index).map_or(0, value);
    }
    let [.., last, counter, flags] = &mut registers;
    *last = value(stack_pointer(processor_state));
    *counter = value(RegisterId::PROGRAM_COUNTER);
    *flags = processor_state;
    Registers::Aarch64(registers)
}

/// Returns the ID of the current stack pointer for a processor state.
pub(super) fn stack_pointer(processor_state: u64) -> RegisterId {
    let mode = processor_state & MODE;
    if mode != USER_MODE && mode & OWN_STACK != 0 {
        RegisterId::KERNEL_STACK_POINTER
    } else {
        RegisterId::USER_STACK_POINTER
    }
}
