//! Breakpoints, watchpoints and steps.

use kiln_debugger::{Access, HardwareBreakpoint, Motion, Trap};
use kiln_hypervisor::{Debugging, RegisterId, VcpuStop};

use crate::guest::{Guest, POWER_OFF, RAM, Recorder};

/// The exception classes of the traps.
const BREAKPOINT_REGISTER: u32 = 0x30;
const STEP: u32 = 0x32;
const WATCHPOINT: u32 = 0x34;
const BREAKPOINT_INSTRUCTION: u32 = 0x3c;

/// An address in RAM for data.
const DATA: u64 = RAM + 0x1000;

/// Runs the guest until a trap. Returns the exception class, and the offset of the next
/// instruction.
fn run_to_trap(guest: &mut Guest, motion: Motion, hardware: &[HardwareBreakpoint]) -> (u32, u64) {
    let debugging = Debugging {
        motion,
        hardware,
        exception: None,
    };
    guest.vcpu.set_debugging(Some(&debugging)).unwrap();
    let stop = guest.vcpu.run(&Recorder::default()).unwrap();
    let VcpuStop::Trap(Trap::Aarch64 { syndrome, .. }) = stop else {
        unreachable!("not a trap: {stop:?}");
    };
    let counter = guest.vcpu.register(RegisterId::PROGRAM_COUNTER).unwrap();
    (syndrome >> 26, counter - RAM)
}

#[test]
#[ignore = "needs a lab host"]
fn a_debugger_stops_at_instructions_and_accesses() {
    let code = [
        0xd503_201f, // nop
        0xd503_201f, // nop
        0xf900_0041, // str x1, [x2]
        0xd420_0000, // brk #0
    ];
    let mut guest = Guest::new(&[&code, POWER_OFF]);
    let data = RegisterId::general(2).unwrap();
    guest.vcpu.set_register(data, DATA).unwrap();
    let hardware = |address, length, access| HardwareBreakpoint {
        address,
        length,
        access,
    };
    assert_eq!(run_to_trap(&mut guest, Motion::Step, &[]), (STEP, 4));
    let breakpoint = hardware(RAM + 8, 4, Access::Execute);
    let trap = run_to_trap(&mut guest, Motion::Continue, &[breakpoint]);
    assert_eq!(trap, (BREAKPOINT_REGISTER, 8));
    // The access has not happened yet.
    let watchpoint = hardware(DATA + 4, 4, Access::Write);
    let trap = run_to_trap(&mut guest, Motion::Continue, &[watchpoint]);
    assert_eq!(trap, (WATCHPOINT, 8));
    let trap = run_to_trap(&mut guest, Motion::Continue, &[]);
    assert_eq!(trap, (BREAKPOINT_INSTRUCTION, 12));

    guest.vcpu.set_debugging(None).unwrap();
    let counter = RegisterId::PROGRAM_COUNTER;
    guest.vcpu.set_register(counter, RAM + 16).unwrap();
    let stop = guest.vcpu.run(&Recorder::default()).unwrap();
    assert_eq!(stop, VcpuStop::PowerOff);
}
