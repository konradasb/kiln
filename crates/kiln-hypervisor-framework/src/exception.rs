//! Exceptions that the hypervisor causes in the guest.
//!
//! KVM offers a request for this purpose. Here, the registers of the vCPU change as if the
//! processor had taken the exception.

/// `PSTATE.PAN`: the kernel cannot access the memory of user space.
const NO_USER_ACCESS: u64 = 1 << 22;
/// `PSTATE.DIT`: the timing of instructions does not depend on the data.
const CONSTANT_TIMING: u64 = 1 << 24;
/// The condition flags of `PSTATE`.
const CONDITIONS: u64 = 0xf << 28;
/// `PSTATE.SSBS`: speculative loads can bypass stores.
const SPECULATIVE_BYPASS: u64 = 1 << 12;
/// The masks for all interrupts and debug exceptions of `PSTATE`.
const MASKS: u64 = 0xf << 6;
/// The mode with exception level 1 and its own stack.
const KERNEL_MODE: u64 = 0b0101;
/// The bits of `PSTATE` that contain the mode.
const MODE: u64 = 0x1f;
/// The bit of the mode that denotes the 32-bit state.
const MODE_32_BIT: u64 = 0x10;

/// `SCTLR_EL1.SPAN`: an exception does not set `PSTATE.PAN`.
const KEEP_USER_ACCESS: u64 = 1 << 23;
/// `SCTLR_EL1.DSSBS`: the value of `PSTATE.SSBS` after an exception.
const DEFAULT_SPECULATIVE_BYPASS: u64 = 1 << 44;

/// The code for a synchronous external abort, in the syndrome of an abort.
const EXTERNAL_ABORT: u64 = 0x10;
/// The bit of a syndrome that denotes an instruction of 32 bits.
const LONG_INSTRUCTION: u64 = 1 << 25;

/// An exception of the guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Exception {
    /// The instruction does not exist.
    UndefinedInstruction,
    /// The execution of this virtual address has failed.
    InstructionAbort(u64),
    /// The access to this virtual address has failed.
    DataAbort(u64),
}

/// The registers that determine how the guest handles an exception.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Context {
    /// The program counter.
    pub(crate) program_counter: u64,
    /// The processor state.
    pub(crate) processor_state: u64,
    /// `SCTLR_EL1`.
    pub(crate) system_control: u64,
    /// `VBAR_EL1`.
    pub(crate) vectors: u64,
}

/// The registers after the exception.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Entry {
    /// The program counter: the address of the handler.
    pub(crate) program_counter: u64,
    /// The processor state.
    pub(crate) processor_state: u64,
    /// `ESR_EL1`.
    pub(crate) syndrome: u64,
    /// `FAR_EL1`, if the exception changes it.
    pub(crate) fault_address: Option<u64>,
}

impl Exception {
    /// Returns the registers after this exception. The saved program counter and processor state
    /// are those of `context`.
    pub(crate) fn enter(self, context: &Context) -> Entry {
        let is_from_user = context.processor_state & MODE & !MODE_32_BIT == 0;
        // The syndromes of aborts differ between user space and the kernel.
        let origin = u64::from(!is_from_user);
        let (class, specific, fault_address) = match self {
            Self::UndefinedInstruction => (0, 0, None),
            Self::InstructionAbort(address) => (0x20 | origin, EXTERNAL_ABORT, Some(address)),
            Self::DataAbort(address) => (0x24 | origin, EXTERNAL_ABORT, Some(address)),
        };
        Entry {
            // The processor ignores the lowest bits of the base.
            program_counter: (context.vectors & !0x7ff)
                .wrapping_add(vector_offset(context.processor_state)),
            processor_state: handler_state(context),
            syndrome: class << 26 | LONG_INSTRUCTION | specific,
            fault_address,
        }
    }
}

/// Returns the offset of the handler for a synchronous exception, which depends on the mode.
fn vector_offset(processor_state: u64) -> u64 {
    match processor_state & MODE {
        KERNEL_MODE => 0x200,
        mode if mode & MODE_32_BIT != 0 => 0x600,
        0 => 0x400,
        // The kernel uses the stack of user space.
        _ => 0,
    }
}

/// Returns the processor state in the handler.
fn handler_state(context: &Context) -> u64 {
    let kept = CONDITIONS | CONSTANT_TIMING | NO_USER_ACCESS;
    let mut state = context.processor_state & kept | MASKS | KERNEL_MODE;
    if context.system_control & KEEP_USER_ACCESS == 0 {
        state |= NO_USER_ACCESS;
    }
    if context.system_control & DEFAULT_SPECULATIVE_BYPASS != 0 {
        state |= SPECULATIVE_BYPASS;
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a context with this processor state.
    fn context(processor_state: u64) -> Context {
        Context {
            program_counter: 0x1000,
            processor_state,
            system_control: KEEP_USER_ACCESS,
            vectors: 0x8_0000,
        }
    }

    #[test]
    fn the_handler_depends_on_the_mode() {
        let handlers = [
            (0x3c5, 0x8_0200),
            (0x3c4, 0x8_0000),
            (0x3c0, 0x8_0400),
            (0x1d0, 0x8_0600),
        ];
        for (state, handler) in handlers {
            let entry = Exception::UndefinedInstruction.enter(&context(state));
            assert_eq!(entry.program_counter, handler);
            assert_eq!(entry.syndrome, 0x200_0000);
            assert_eq!(entry.fault_address, None);
        }
    }

    #[test]
    fn an_abort_names_its_origin_and_address() {
        let from_kernel = Exception::DataAbort(0x30).enter(&context(0x3c5));
        assert_eq!(from_kernel.syndrome, 0x9600_0010);
        assert_eq!(from_kernel.fault_address, Some(0x30));
        let from_user = Exception::DataAbort(0x30).enter(&context(0));
        assert_eq!(from_user.syndrome, 0x9200_0010);
        let instruction = Exception::InstructionAbort(0x40).enter(&context(0));
        assert_eq!(instruction.syndrome, 0x8200_0010);
        assert_eq!(instruction.fault_address, Some(0x40));
    }

    #[test]
    fn the_handler_runs_in_the_kernel_with_masked_interrupts() {
        let conditions = 0b1010 << 28;
        // Single-stepping and an illegal state must not continue in the handler.
        let state = conditions | 1 << 21 | 1 << 20 | SPECULATIVE_BYPASS;
        let mut context = context(state);
        let entry = Exception::UndefinedInstruction.enter(&context);
        assert_eq!(entry.processor_state, conditions | 0x3c5);
        context.system_control = DEFAULT_SPECULATIVE_BYPASS;
        let entry = Exception::UndefinedInstruction.enter(&context);
        let expected = conditions | NO_USER_ACCESS | SPECULATIVE_BYPASS | 0x3c5;
        assert_eq!(entry.processor_state, expected);
    }

    #[test]
    fn every_base_of_the_vectors_is_accepted() {
        let mut context = context(0x3c5);
        context.vectors = u64::MAX;
        let entry = Exception::UndefinedInstruction.enter(&context);
        assert_eq!(entry.program_counter, 0xffff_ffff_ffff_fa00);
    }
}
