//! The state of a vCPU whose guest the processor refused to enter.
//!
//! The reason code of the processor names only a group of fields, such as the guest state or the
//! control fields. The state shows whether the guest has caused the refusal. If it is valid, the
//! cause is KVM, the processor, or the hypervisor below a host that is itself a VM.

use std::arch::x86_64::__cpuid;

use kiln_hypervisor::vcpu_state::PendingEvents;
use kiln_hypervisor::{ModelRegister, SystemRegisters};
use kvm_ioctls::VcpuFd;

use super::vcpu_state::read_events;
use super::{model_registers, registers};

/// The model-specific registers that the processor loads at the entry: `IA32_SPEC_CTRL`,
/// `IA32_DEBUGCTL` and `IA32_PAT`. `IA32_EFER` is one of the system registers.
const LOADED_REGISTERS: [u32; 3] = [0x48, 0x1d9, 0x277];

/// The offset of a bitmap in the local APIC with a bit for each interrupt vector in service.
const IN_SERVICE: usize = 0x100;

/// The offset of the same bitmap for the requested vectors.
const REQUESTED: usize = 0x200;

/// The state that the processor checks at the entry. It excludes the general registers except `rip`
/// and `rflags`, because they can contain secrets of the guest. A part that KVM does not return is
/// `None`.
#[derive(Debug)]
#[expect(dead_code, reason = "the fields are only printed")]
struct EntryState {
    /// Whether the host is itself a VM.
    is_host_virtual: bool,
    /// The instruction pointer and the flags.
    rip_and_rflags: Option<[u64; 2]>,
    /// The segment and control registers.
    system: Option<SystemRegisters>,
    /// The exception or interrupt that the entry would have injected, and the pending ones.
    events: Option<PendingEvents>,
    /// The number of the run state in KVM.
    run_state: Option<u32>,
    /// The debug registers DR6 and DR7.
    debug: Option<[u64; 2]>,
    /// The highest vectors that the local APIC has in service, and that it has requested.
    interrupts: Option<[Option<usize>; 2]>,
    /// The model-specific registers that the processor model has.
    model: Vec<ModelRegister>,
}

/// Returns the state of this vCPU in one line.
pub(crate) fn describe(vcpu: &VcpuFd) -> String {
    let general = registers::general_registers(vcpu).ok();
    // The run state is read first, as for a snapshot.
    let run_state = vcpu.get_mp_state().ok().map(|state| state.mp_state);
    let state = EntryState {
        is_host_virtual: is_host_virtual(),
        rip_and_rflags: general.map(|general| [general.rip, general.rflags]),
        system: registers::system_registers(vcpu).ok(),
        events: read_events(vcpu).ok(),
        run_state,
        debug: vcpu
            .get_debug_regs()
            .ok()
            .map(|debug| [debug.dr6, debug.dr7]),
        interrupts: vcpu.get_lapic().ok().map(|controller| {
            let registers = controller.regs.map(i8::cast_unsigned);
            [IN_SERVICE, REQUESTED].map(|bitmap| highest_vector(&registers, bitmap))
        }),
        model: LOADED_REGISTERS
            .iter()
            .filter_map(|index| model_registers(vcpu, &[*index]).ok())
            .flatten()
            .collect(),
    };
    format!("{state:x?}")
}

/// Returns whether the processor reports a hypervisor.
fn is_host_virtual() -> bool {
    const HYPERVISOR: u32 = 1 << 31;
    __cpuid(1).ecx & HYPERVISOR != 0
}

/// Returns the highest vector whose bit is set in a bitmap of the local APIC. The bitmap consists
/// of 8 registers with 32 bits each, which are 16 bytes apart.
fn highest_vector(registers: &[u8], bitmap: usize) -> Option<usize> {
    (0..256).rev().find(|vector| {
        let byte = bitmap + vector / 32 * 16 + vector % 32 / 8;
        registers
            .get(byte)
            .is_some_and(|byte| byte >> (vector % 8) & 1 != 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_highest_vector_is_found() {
        let mut registers = [0; 1024];
        assert_eq!(highest_vector(&registers, REQUESTED), None);
        // The vectors 0x31 and 0xec are requested, and 0xf3 is in service.
        registers[0x210 + 2] = 1 << 1;
        assert_eq!(highest_vector(&registers, REQUESTED), Some(0x31));
        registers[0x270 + 1] = 1 << 4;
        registers[0x170 + 2] = 1 << 3;
        assert_eq!(highest_vector(&registers, REQUESTED), Some(0xec));
        assert_eq!(highest_vector(&registers, IN_SERVICE), Some(0xf3));
        assert_eq!(highest_vector(&[], REQUESTED), None);
    }

    #[test]
    #[ignore = "needs a lab host"]
    fn kvm_returns_all_parts_of_the_state() {
        let kvm = kvm_ioctls::Kvm::new().unwrap();
        let vm = kvm.create_vm().unwrap();
        super::super::prepare(&vm).unwrap();
        let description = describe(&vm.create_vcpu(0).unwrap());
        assert!(!description.contains(": None"), "{description}");
        // The reset vector.
        assert!(description.contains("[fff0, 2]"), "{description}");
    }
}
