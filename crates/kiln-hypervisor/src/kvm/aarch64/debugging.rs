//! Breakpoints, watchpoints and single steps on aarch64.
//!
//! While a debugger is attached, KVM forwards all debug exceptions of the guest, also those that
//! the guest causes for itself.

use kiln_debugger::{Access, HardwareBreakpoint, Motion, Trap};
use kvm_bindings::{
    KVM_GUESTDBG_ENABLE, KVM_GUESTDBG_SINGLESTEP, KVM_GUESTDBG_USE_HW, KVM_GUESTDBG_USE_SW_BP,
    kvm_debug_exit_arch, kvm_guest_debug, kvm_guest_debug_arch,
};
use kvm_ioctls::VcpuFd;

use super::super::refused;
use crate::{Debugging, HypervisorError};

/// The bit of a control register that enables a breakpoint, and the bits for the kernel and for
/// user space.
const ENABLED: u64 = 0b111;

/// The position of the four bits of a breakpoint control register that select the bytes of the
/// instruction.
const INSTRUCTION: u64 = 0b1111 << 5;

/// Applies the settings of a debugger, or removes them.
pub(in crate::kvm) fn set_debugging(
    vcpu: &VcpuFd,
    debugging: Option<&Debugging>,
) -> Result<(), HypervisorError> {
    let request = debugging.map_or_else(kvm_guest_debug::default, |debugging| kvm_guest_debug {
        control: control(debugging),
        pad: 0,
        arch: registers(debugging.hardware),
    });
    vcpu.set_guest_debug(&request)
        .map_err(refused("set the breakpoints of a vCPU"))
}

/// Returns the control flags of KVM.
fn control(debugging: &Debugging) -> u32 {
    let mut control = KVM_GUESTDBG_ENABLE | KVM_GUESTDBG_USE_SW_BP;
    if !debugging.hardware.is_empty() {
        control |= KVM_GUESTDBG_USE_HW;
    }
    if debugging.motion == Motion::Step {
        control |= KVM_GUESTDBG_SINGLESTEP;
    }
    control
}

/// Returns the values of the debug registers. The debugger has checked the number of breakpoints.
fn registers(breakpoints: &[HardwareBreakpoint]) -> kvm_guest_debug_arch {
    let mut registers = kvm_guest_debug_arch::default();
    let (instructions, data): (Vec<&HardwareBreakpoint>, Vec<_>) = breakpoints
        .iter()
        .partition(|breakpoint| breakpoint.access == Access::Execute);
    let slots = registers.dbg_bcr.iter_mut().zip(&mut registers.dbg_bvr);
    for ((control, value), breakpoint) in slots.zip(instructions) {
        *value = breakpoint.address;
        *control = ENABLED | INSTRUCTION;
    }
    let slots = registers.dbg_wcr.iter_mut().zip(&mut registers.dbg_wvr);
    for ((control, value), breakpoint) in slots.zip(data) {
        let accesses: u64 = match breakpoint.access {
            Access::Read => 0b01,
            Access::Write | Access::Execute => 0b10,
            Access::ReadWrite => 0b11,
        };
        // One bit for each watched byte of the eight bytes from `value` on.
        let bytes = u64::from(u8::MAX) >> 8_u32.saturating_sub(breakpoint.length.into());
        let offset = breakpoint.address & 7;
        *value = breakpoint.address & !7;
        *control = ENABLED | accesses << 3 | (bytes << offset & 0xff) << 5;
    }
    registers
}

/// Returns the trap of a debug exit.
pub(in crate::kvm) fn trap(exit: &kvm_debug_exit_arch) -> Trap {
    Trap::Aarch64 {
        syndrome: exit.hsr,
        address: exit.far,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The number of the request in the seccomp filter of `kiln-confinement` contains this size.
    #[test]
    fn the_request_has_the_expected_size() {
        assert_eq!(size_of::<kvm_guest_debug>(), 520);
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
            breakpoint(0x2004, 4, Access::Write),
            breakpoint(0x3000, 8, Access::ReadWrite),
        ]);
        assert_eq!(registers.dbg_bvr[..2], [0x1000, 0]);
        assert_eq!(registers.dbg_bcr[..2], [0x1e7, 0]);
        assert_eq!(registers.dbg_wvr[..3], [0x2000, 0x3000, 0]);
        assert_eq!(registers.dbg_wcr[..3], [0x1e17, 0x1fff, 0]);
    }
}
