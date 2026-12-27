//! The registers of a vCPU, in the order of a core file.

use kiln_core_file::{Machine, Registers};
use kiln_hypervisor::VcpuState;

/// The architecture in the header of a core file.
pub(crate) const MACHINE: Machine = Machine::X86_64;

/// Returns the registers of a vCPU for a crash dump.
pub(in crate::machine) fn registers_of(state: &VcpuState) -> Registers {
    /// The number of the interrupted system call. There is none, as after an interrupt.
    const NO_SYSTEM_CALL: u64 = u64::MAX;
    let general = state.general_registers();
    let system = state.system_registers();
    Registers::X86_64([
        general.r15,
        general.r14,
        general.r13,
        general.r12,
        general.rbp,
        general.rbx,
        general.r11,
        general.r10,
        general.r9,
        general.r8,
        general.rax,
        general.rcx,
        general.rdx,
        general.rsi,
        general.rdi,
        NO_SYSTEM_CALL,
        general.rip,
        system.cs.selector.into(),
        general.rflags,
        general.rsp,
        system.ss.selector.into(),
        system.fs.base,
        system.gs.base,
        system.ds.selector.into(),
        system.es.selector.into(),
        system.fs.selector.into(),
        system.gs.selector.into(),
    ])
}
