//! The interrupt mask of aarch64 during a single step.
//!
//! While a debugger has stopped a guest, its timer expires. With the next step, the guest would
//! enter the interrupt handler instead of executing the instruction, and a breakpoint could never
//! be left. Interrupts are therefore masked during a step. On x86-64, KVM does this. On aarch64,
//! the mask is a part of the processor state, so the step must not execute an instruction that
//! uses this part.

/// `eret`, which replaces the processor state. The last bits select the variants with pointer
/// authentication (`eretaa` and `eretab`).
const EXCEPTION_RETURNS: [u32; 3] = [0xd69f_03e0, 0xd69f_0bff, 0xd69f_0fff];

/// The bits of `msr DAIF, x0` and `mrs x0, DAIF`, without the direction and the register.
const MASK_REGISTER: u32 = 0xd51b_4220;

/// The bits in which the two instructions and their registers differ.
const MASK_REGISTER_VARIANTS: u32 = 1 << 21 | 0x1f;

/// The bits of `msr DAIFSet, #0`, without the choice between `DAIFSet` and `DAIFClr` and the
/// immediate.
const MASK_BITS: u32 = 0xd503_40df;

/// The bits in which the variants of this instruction differ.
const MASK_BITS_VARIANTS: u32 = 1 << 5 | 0xf00;

/// Returns whether an aarch64 instruction reads or changes the interrupt mask.
pub(crate) fn uses_interrupt_mask(instruction: u32) -> bool {
    EXCEPTION_RETURNS.contains(&instruction)
        || instruction & !MASK_REGISTER_VARIANTS == MASK_REGISTER
        || instruction & !MASK_BITS_VARIANTS == MASK_BITS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_with_the_mask_are_recognised() {
        // The encodings are from the assembler of LLVM.
        for (instruction, name) in [
            (0xd503_42df, "msr DAIFSet, #2"),
            (0xd503_43df, "msr DAIFSet, #3"),
            (0xd503_42ff, "msr DAIFClr, #2"),
            (0xd51b_4220, "msr DAIF, x0"),
            (0xd51b_4235, "msr DAIF, x21"),
            (0xd53b_4220, "mrs x0, DAIF"),
            (0xd69f_03e0, "eret"),
            (0xd69f_0bff, "eretaa"),
            (0xd69f_0fff, "eretab"),
        ] {
            assert!(uses_interrupt_mask(instruction), "{name}");
        }
        for (instruction, name) in [
            (0xd503_201f, "nop"),
            (0xd503_207f, "wfi"),
            (0xd65f_03c0, "ret"),
            (0xd53b_4200, "mrs x0, NZCV"),
            (0xd538_4100, "mrs x0, SP_EL0"),
            (0xd500_419f, "msr PAN, #1"),
            (0xd503_3fdf, "isb"),
        ] {
            assert!(!uses_interrupt_mask(instruction), "{name}");
        }
    }
}
