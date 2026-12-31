//! Tests of breakpoints and traps that occur rarely.

use super::*;

/// A trap at a hardware breakpoint of an aarch64 vCPU.
const HARDWARE_BREAKPOINT: Trap = Trap::Aarch64 {
    syndrome: 0xc200_0022,
    address: 0,
};

/// A trap after a single step of an aarch64 vCPU.
const STEP: Trap = Trap::Aarch64 {
    syndrome: 0xca00_0022,
    address: 0,
};

#[test]
fn the_number_of_breakpoints_is_limited() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    let set = |number: u64| format!("Z0,{:x},1", FUNCTION + number);
    for number in 0..1024 {
        assert_eq!(debugger.ask(&set(number)), "OK");
    }
    assert_eq!(debugger.ask(&set(1024)), "E.too many breakpoints");
    // A repeated command changes nothing, so one removal suffices.
    assert_eq!(debugger.ask(&set(0)), "OK");
    assert_eq!(debugger.ask(&format!("z0,{FUNCTION:x},1")), "OK");
    debugger.run("c");
    assert_eq!(debugger.guest.bytes(0x9000), [0, 0xcc]);
}

#[test]
fn two_addresses_of_one_instruction_have_one_breakpoint() {
    let guest = SimulatedGuest::x86_64();
    // The following 2 MiB of the address space refer to the same memory.
    guest.write_u64(0x3008, 0x1e3);
    guest.write_u64(0x9000, 0x55);
    let mut debugger = Debugger::new(guest);
    let other = FUNCTION + 0x20_0000;
    for address in [FUNCTION, other] {
        assert_eq!(debugger.ask(&format!("Z0,{address:x},1")), "OK");
    }
    debugger.run("c");
    assert_eq!(debugger.guest.bytes(0x9000), [0xcc]);
    debugger.guest.set(0, "rip", other);
    assert_eq!(debugger.trap(0, INT3), None);
    assert!(debugger.reply().unwrap().ends_with("swbreak:;"));
    // The original instruction, and not the breakpoint of the first address.
    assert_eq!(debugger.guest.bytes(0x9000), [0x55]);
}

#[test]
fn a_watchpoint_does_not_hide_a_hardware_breakpoint() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    assert_eq!(debugger.ask(&format!("Z2,{FUNCTION:x},8")), "OK");
    assert_eq!(debugger.ask(&format!("Z1,{FUNCTION:x},1")), "OK");
    debugger.run("c");
    let trap = Trap::X86_64 {
        exception: 1,
        dr6: 1 << 1,
    };
    assert_eq!(debugger.trap(0, trap), None);
    assert!(debugger.reply().unwrap().ends_with("hwbreak:;"));
}

#[test]
fn a_hardware_breakpoint_on_arm_is_reported() {
    let mut debugger = Debugger::new(SimulatedGuest::aarch64());
    assert_eq!(debugger.ask("Z1,9000,4"), "OK");
    let (_, hardware) = debugger.run("c");
    assert_eq!(hardware.len(), 1);
    debugger.guest.set(1, "pc", 0x9000);
    assert_eq!(debugger.trap(1, HARDWARE_BREAKPOINT), None);
    let stop = debugger.reply().unwrap();
    assert!(stop.starts_with("T05thread:2;"), "{stop}");
    assert!(stop.ends_with("hwbreak:;"), "{stop}");

    // The guest has a breakpoint of its own at another address.
    debugger.run("c");
    let request = debugger.trap(0, HARDWARE_BREAKPOINT);
    assert!(matches!(request, Some(Request::Run { .. })), "{request:?}");
    assert_eq!(debugger.guest.value(0, "ELR_EL1"), 0x8000);
    assert_eq!(debugger.guest.value(0, "ESR_EL1"), 0xc600_0022);
}

#[test]
fn an_instruction_that_cannot_be_read_is_not_masked() {
    let mut guest = SimulatedGuest::aarch64();
    // The guest has jumped beyond its memory.
    guest.set(0, "pc", 0x4000_0000);
    let mut debugger = Debugger::new(guest);
    debugger.run("vCont;s:1");
    assert_eq!(debugger.guest.value(0, "cpsr"), 0x5);
    assert_eq!(debugger.trap(0, STEP), None);
    assert!(debugger.reply().unwrap().starts_with("T05thread:1;"));
}

#[test]
fn a_vcpu_can_disappear_during_a_step() {
    let mut debugger = Debugger::new(SimulatedGuest::aarch64());
    assert_eq!(debugger.ask("Hg2"), "OK");
    debugger.run("s");
    assert_eq!(debugger.guest.value(1, "cpsr"), 0xc5);
    // The guest has turned the vCPU off.
    debugger.guest.registers.remove(&1);
    debugger
        .session
        .stopped(&mut debugger.guest, Stop::Pause, &[]);
    assert!(debugger.reply().unwrap().starts_with("T02thread:1;"));
    let pc = debugger.ask("p20");
    assert_eq!(pc, "0080000000000000");
    assert_eq!(debugger.request("vCont;c:2"), None);
    assert_eq!(debugger.reply().unwrap(), "E16");
}

#[test]
fn traps_of_the_guest_cause_no_unbounded_output() {
    let guest = SimulatedGuest::x86_64();
    guest.write_u64(0x3008, 0x1e3);
    let mut debugger = Debugger::new(guest);
    // The guest removes these addresses, and the processor has fewer hardware breakpoints.
    for number in 0..1024_u64 {
        let address = FUNCTION + 0x20_0000 + number;
        assert_eq!(debugger.ask(&format!("Z0,{address:x},1")), "OK");
    }
    debugger.run("c");
    debugger.guest.write_u64(0x3008, 0);
    for _ in 0..100 {
        // The debugger does not know this breakpoint of the guest, and reads nothing meanwhile.
        let request = debugger.trap(0, INT3);
        assert!(matches!(request, Some(Request::Run { .. })));
    }
    let waiting = debugger.session.output().len();
    assert!(waiting < 300 << 10, "{waiting} bytes");
}

#[test]
fn a_removed_watchpoint_is_not_reported_for_a_later_one() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    let watchpoint = format!("2,{:x},8", KERNEL + 0xa000);
    assert_eq!(debugger.ask(&format!("Z{watchpoint}")), "OK");
    debugger.run("c");
    let hit = Trap::X86_64 {
        exception: 1,
        dr6: 1,
    };
    let hits = [(0, hit), (1, hit)];
    let request = debugger
        .session
        .stopped(&mut debugger.guest, Stop::Trap, &hits);
    assert_eq!(request, None);
    assert!(debugger.reply().unwrap().contains("watch"));

    assert_eq!(debugger.ask(&format!("z{watchpoint}")), "OK");
    debugger.run("c");
    debugger
        .session
        .stopped(&mut debugger.guest, Stop::Pause, &[]);
    assert!(debugger.reply().unwrap().starts_with("T02"));
    assert_eq!(debugger.ask(&format!("Z{watchpoint}")), "OK");
    assert!(debugger.request("c").is_some());
}
