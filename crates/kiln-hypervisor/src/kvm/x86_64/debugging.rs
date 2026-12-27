//! Breakpoints, watchpoints and single steps on x86-64.
//!
//! While KVM uses the debug registers for a debugger, those of the guest have no effect. The guest
//! still reads the values that it has written.

use std::io;

use kiln_debugger::{Access, Exception, HardwareBreakpoint, Motion, Trap};
use kvm_bindings::{
    KVM_GUESTDBG_BLOCKIRQ, KVM_GUESTDBG_ENABLE, KVM_GUESTDBG_INJECT_BP, KVM_GUESTDBG_INJECT_DB,
    KVM_GUESTDBG_SINGLESTEP, KVM_GUESTDBG_USE_HW_BP, KVM_GUESTDBG_USE_SW_BP, kvm_debug_exit_arch,
    kvm_guest_debug, kvm_guest_debug_arch,
};
use kvm_ioctls::VcpuFd;

use super::super::refused;
use crate::{Debugging, HypervisorError};

/// The bits of DR7 that are always set, or that request exact data breakpoints.
const CONTROL: u64 = 0x600;

/// The bits of DR6 that report the cause of an exception.
const CAUSES: u64 = 0xe00f;

/// The number of the exception of steps, hardware breakpoints and watchpoints, `#DB`.
const DEBUG_EXCEPTION: u32 = 1;

/// The number of debug registers for addresses.
const ADDRESS_REGISTERS: usize = 4;

/// Applies the settings of a debugger, or removes them.
pub(in crate::kvm) fn set_debugging(
    vcpu: &VcpuFd,
    debugging: Option<&Debugging>,
) -> Result<(), HypervisorError> {
    let refused = refused("set the breakpoints of a vCPU");
    let Some(debugging) = debugging else {
        return vcpu
            .set_guest_debug(&kvm_guest_debug::default())
            .map_err(refused);
    };
    if let Some(Exception::Debug(causes)) = debugging.exception {
        report_causes(vcpu, causes)?;
    }
    let mut request = kvm_guest_debug {
        control: control(debugging),
        pad: 0,
        arch: registers(debugging.hardware),
    };
    match vcpu.set_guest_debug(&request) {
        // Kernels before 5.15 do not know this flag. Steps can then end in an interrupt handler.
        Err(error)
            if io::Error::from(error).kind() == io::ErrorKind::InvalidInput
                && request.control & KVM_GUESTDBG_BLOCKIRQ != 0 =>
        {
            request.control &= !KVM_GUESTDBG_BLOCKIRQ;
            vcpu.set_guest_debug(&request)
        }
        result => result,
    }
    .map_err(refused)
}

/// Returns the control flags of KVM.
fn control(debugging: &Debugging) -> u32 {
    let mut control = KVM_GUESTDBG_ENABLE | KVM_GUESTDBG_USE_SW_BP;
    if !debugging.hardware.is_empty() {
        control |= KVM_GUESTDBG_USE_HW_BP;
    }
    if debugging.motion == Motion::Step {
        control |= KVM_GUESTDBG_SINGLESTEP | KVM_GUESTDBG_BLOCKIRQ;
    }
    control
        | match debugging.exception {
            Some(Exception::Breakpoint) => KVM_GUESTDBG_INJECT_BP,
            Some(Exception::Debug(_)) => KVM_GUESTDBG_INJECT_DB,
            None => 0,
        }
}

/// Returns the values of the debug registers. The debugger has checked the number of breakpoints.
fn registers(breakpoints: &[HardwareBreakpoint]) -> kvm_guest_debug_arch {
    let mut debugreg = [0; 8];
    let mut control = CONTROL;
    let slots = breakpoints.iter().take(ADDRESS_REGISTERS);
    for ((slot, breakpoint), register) in (0_u32..).zip(slots).zip(&mut debugreg) {
        *register = breakpoint.address;
        let condition: u64 = match breakpoint.access {
            Access::Execute => 0b00,
            Access::Write => 0b01,
            Access::Read | Access::ReadWrite => 0b11,
        };
        let length: u64 = match (breakpoint.access, breakpoint.length) {
            (Access::Execute, _) | (_, 1) => 0b00,
            (_, 2) => 0b01,
            (_, 4) => 0b11,
            _ => 0b10,
        };
        let enabled: u64 = 0b10;
        control |= enabled << (2 * slot) | (length << 2 | condition) << (16 + 4 * slot);
    }
    let [.., last] = &mut debugreg;
    *last = control;
    kvm_guest_debug_arch { debugreg }
}

/// Reports the causes of an injected exception in the DR6 of the guest, which KVM does not do.
fn report_causes(vcpu: &VcpuFd, causes: u64) -> Result<(), HypervisorError> {
    let registers = vcpu.get_debug_regs();
    let mut registers = registers.map_err(refused("read the debug registers"))?;
    registers.dr6 |= causes & CAUSES;
    vcpu.set_debug_regs(&registers)
        .map_err(refused("set the debug registers"))
}

/// Returns the trap of a debug exit.
pub(in crate::kvm) fn trap(exit: &kvm_debug_exit_arch) -> Trap {
    let has_causes = exit.exception == DEBUG_EXCEPTION;
    Trap::X86_64 {
        exception: exit.exception,
        // For other exceptions, KVM leaves the value of an earlier exit.
        dr6: if has_causes { exit.dr6 } else { 0 },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The number of the request in the seccomp filter of `kiln-confinement` contains this size.
    #[test]
    fn the_request_has_the_expected_size() {
        assert_eq!(size_of::<kvm_guest_debug>(), 72);
    }

    #[test]
    fn debug_registers_describe_each_breakpoint() {
        let breakpoint = |address, length, access| HardwareBreakpoint {
            address,
            length,
            access,
        };
        let registers = registers(&[
            breakpoint(0x1000, 1, Access::Execute),
            breakpoint(0x2000, 8, Access::Write),
            breakpoint(0x3004, 4, Access::ReadWrite),
        ]);
        assert_eq!(registers.debugreg[..4], [0x1000, 0x2000, 0x3004, 0]);
        // Bits 1, 3 and 5 enable the breakpoints. Each has four bits from bit 16 on.
        assert_eq!(registers.debugreg[7], 0x0f90_062a);
    }

    #[test]
    fn a_step_and_an_exception_have_flags() {
        let debugging = Debugging {
            motion: Motion::Step,
            hardware: &[],
            exception: Some(Exception::Breakpoint),
        };
        assert_eq!(control(&debugging), 0x19_0003);
    }
}
