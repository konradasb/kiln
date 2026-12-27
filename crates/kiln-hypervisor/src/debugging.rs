//! The settings of a vCPU for a debugger of its guest.

use kiln_debugger::{Exception, HardwareBreakpoint, Motion};

/// The behaviour of a vCPU while a debugger is attached. In addition to the traps that these
/// settings cause, the vCPU stops at every breakpoint instruction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Debugging<'settings> {
    /// How far the vCPU runs.
    pub motion: Motion,
    /// The breakpoints and watchpoints of the processor. The index of an element is the number of
    /// its register on x86-64.
    pub hardware: &'settings [HardwareBreakpoint],
    /// An exception to deliver before the next instruction. Only x86-64 supports it.
    pub exception: Option<Exception>,
}
