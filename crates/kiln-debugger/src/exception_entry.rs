//! Delivery of a debug exception to an aarch64 guest.
//!
//! While a debugger is attached, KVM passes all debug exceptions of the guest to the VMM, also
//! those that the guest has caused for itself: Linux uses `brk` for warnings and probes, and
//! debuggers in the guest use single steps. KVM has no request that returns such an exception to an
//! aarch64 guest. This module therefore changes the registers as the processor does when it takes
//! an exception to EL1.

use crate::Registers;

/// The bits of the processor state that contain the exception level.
const LEVEL: u64 = 0xc;

/// The exception level of the kernel.
const KERNEL_LEVEL: u64 = 0x4;

/// The bit of the processor state that selects the stack pointer of the exception level.
const OWN_STACK: u64 = 1;

/// The bit of the processor state for the 32-bit state.
const IS_32_BIT: u64 = 1 << 4;

/// The bits of the processor state that mask debug exceptions, `SError`, interrupts and fast
/// interrupts.
const ALL_MASKS: u64 = 0xf << 6;

/// The bits of the processor state that an exception keeps: the conditions, DIT and PAN. All others
/// are cleared, or have a new value. TCO would become 1, but only with memory tagging, which guests
/// do not have.
const KEPT: u64 = 0xf000_0000 | 1 << 24 | PRIVILEGED_ACCESS_NEVER;

/// The bit of the processor state that prevents accesses to user memory.
const PRIVILEGED_ACCESS_NEVER: u64 = 1 << 22;

/// The bit of `SCTLR_EL1` that leaves [`PRIVILEGED_ACCESS_NEVER`] unchanged by an exception.
const KEEPS_PRIVILEGED_ACCESS: u64 = 1 << 23;

/// The bit of the processor state that permits speculative store bypass.
const SPECULATIVE_STORE_BYPASS: u64 = 1 << 12;

/// The bit of `SCTLR_EL1` with the value of [`SPECULATIVE_STORE_BYPASS`] after an exception.
const DEFAULT_STORE_BYPASS: u64 = 1 << 44;

/// The position of the exception class in a syndrome.
const CLASS_SHIFT: u32 = 26;

/// Changes the registers of a vCPU to those after a debug exception with this syndrome. `address`
/// is the accessed address of a watchpoint.
pub(crate) fn enter_exception(registers: &mut Registers, syndrome: u32, address: u64) {
    let state = registers.value("cpsr");
    let comes_from_kernel = state & (LEVEL | IS_32_BIT) == KERNEL_LEVEL;
    let class = syndrome >> CLASS_SHIFT;
    // The syndrome is that of an exception to EL2. The classes of breakpoints, steps and
    // watchpoints distinguish whether the exception level has changed.
    let has_level = matches!(class, 0x30 | 0x32 | 0x34);
    let syndrome = if comes_from_kernel && has_level {
        syndrome | 1 << CLASS_SHIFT
    } else {
        syndrome
    };
    let vector = match (comes_from_kernel, state & IS_32_BIT, state & OWN_STACK) {
        (true, _, 0) => 0x000,
        (true, ..) => 0x200,
        (false, 0, _) => 0x400,
        (false, ..) => 0x600,
    };
    let control = registers.value("SCTLR_EL1");
    let mut new_state = state & KEPT | ALL_MASKS | KERNEL_LEVEL | OWN_STACK;
    if control & KEEPS_PRIVILEGED_ACCESS == 0 {
        new_state |= PRIVILEGED_ACCESS_NEVER;
    }
    if control & DEFAULT_STORE_BYPASS != 0 {
        new_state |= SPECULATIVE_STORE_BYPASS;
    }
    registers.set_value("ESR_EL1", syndrome.into());
    registers.set_value("ELR_EL1", registers.program_counter());
    registers.set_value("SPSR_EL1", state);
    if matches!(class, 0x34 | 0x35) {
        registers.set_value("FAR_EL1", address);
    }
    let vectors = registers.value("VBAR_EL1");
    registers.set_program_counter(vectors.wrapping_add(vector));
    registers.set_value("cpsr", new_state);
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::*;
    use crate::Architecture;

    fn entered(state: u64, syndrome: u32) -> Registers {
        entered_with(KEEPS_PRIVILEGED_ACCESS, state, syndrome)
    }

    fn entered_with(control: u64, state: u64, syndrome: u32) -> Registers {
        let read = |name| {
            let value: u64 = match name {
                "pc" => 0xffff_8000_8001_0000,
                "VBAR_EL1" => 0xffff_8000_8000_0800,
                "SCTLR_EL1" => control,
                "cpsr" => state,
                _ => 0,
            };
            Ok::<_, Infallible>(Some(value.into()))
        };
        let mut registers = Registers::read(Architecture::Aarch64, read).unwrap();
        enter_exception(&mut registers, syndrome, 0x1234);
        registers
    }

    #[test]
    fn a_breakpoint_of_the_kernel_reaches_its_handler() {
        let registers = entered(0x6040_0005, 0xf200_0800);
        assert_eq!(registers.program_counter(), 0xffff_8000_8000_0a00);
        assert_eq!(registers.value("ELR_EL1"), 0xffff_8000_8001_0000);
        assert_eq!(registers.value("SPSR_EL1"), 0x6040_0005);
        assert_eq!(registers.value("ESR_EL1"), 0xf200_0800);
        assert_eq!(registers.value("cpsr"), 0x6040_03c5);
        assert_eq!(registers.value("FAR_EL1"), 0);
    }

    #[test]
    fn a_program_and_a_kernel_have_different_vectors() {
        assert_eq!(entered(0, 0xf200_0000).program_counter() & 0x7ff, 0x400);
        assert_eq!(entered(0x10, 0xf200_0000).program_counter() & 0x7ff, 0x600);
        assert_eq!(entered(4, 0xf200_0000).program_counter() & 0x7ff, 0);
    }

    #[test]
    fn the_kernel_chooses_a_part_of_the_new_state() {
        let state = |control| entered_with(control, 0x5, 0xf200_0000).value("cpsr");
        assert_eq!(state(KEEPS_PRIVILEGED_ACCESS), 0x3c5);
        assert_eq!(state(0), 0x40_03c5);
        assert_eq!(state(DEFAULT_STORE_BYPASS), 0x40_13c5);
        // The guest has set DIT and SSBS.
        let own = entered(0x100_1005, 0xf200_0000);
        assert_eq!(own.value("cpsr"), 0x100_03c5);
    }

    #[test]
    fn the_class_reports_the_origin() {
        assert_eq!(entered(5, 0xca00_0022).value("ESR_EL1"), 0xce00_0022);
        assert_eq!(entered(0, 0xca00_0022).value("ESR_EL1"), 0xca00_0022);
        let watchpoint = entered(5, 0xd200_0061);
        assert_eq!(watchpoint.value("ESR_EL1"), 0xd600_0061);
        assert_eq!(watchpoint.value("FAR_EL1"), 0x1234);
    }
}
