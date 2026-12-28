//! Tests of commands that debuggers send rarely.

use super::*;

#[test]
fn a_debugger_changes_all_registers_at_once() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    assert_eq!(debugger.ask("vCont?"), "vCont;c;C;s;S");
    // The packet ends after `rbx`, the second register.
    let values = "efbeadde00000000dec0ad0b00000000";
    assert_eq!(debugger.ask(&format!("G{values}")), "OK");
    assert_eq!(debugger.guest.value(0, "rax"), 0xdead_beef);
    assert_eq!(debugger.guest.value(0, "rbx"), 0x0bad_c0de);
    assert_eq!(debugger.guest.value(0, "rip"), KERNEL + 0x8000);
    // A register is not complete.
    let refused = debugger.ask("G0000");
    assert_eq!(refused, "E.the value or the register is invalid");
    assert_eq!(debugger.guest.value(0, "rax"), 0xdead_beef);
}

#[test]
fn an_old_debugger_receives_numbers_of_errors() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    debugger.ask("qSupported:swbreak+");
    assert_eq!(debugger.ask("m1000,8"), "E0e");
    assert_eq!(debugger.ask("T3"), "E16");
    assert_eq!(debugger.ask(&format!("Z2,{FUNCTION:x},40")), "E1c");
    assert_eq!(debugger.ask("P4c=ffffffffffffffff"), "E05");
}

#[test]
fn a_person_can_return_to_virtual_addresses() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    debugger.guest.write_u64(0x9000, 0x1234);
    let mut monitor = |text: &str| {
        let command = String::from_utf8(encode(text.as_bytes())).unwrap();
        debugger.ask(&format!("qRcmd,{command}"))
    };
    monitor("memory physical");
    monitor("memory virtual");
    assert_eq!(debugger.ask(&format!("m{FUNCTION:x},2")), "3412");
    let no_memory = "E.the guest has no memory at this address";
    assert_eq!(debugger.ask("m9000,2"), no_memory);
}

#[test]
fn a_write_beyond_the_memory_has_no_effect() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    let end = KERNEL + 0x10_0000;
    let refused = debugger.ask(&format!("M{:x},4:a5a5a5a5", end - 2));
    assert_eq!(refused, "E.the guest has no memory at this address");
    assert_eq!(debugger.guest.bytes(0xf_fffe), [0; 2]);
}

#[test]
fn memory_ends_with_the_address_space() {
    let guest = SimulatedGuest::x86_64();
    // The last page of the address space is at the physical address 0x9000.
    guest.write_u64(0x2000 + 511 * 8, 0x3063);
    guest.write_u64(0x3000 + 511 * 8, 0x4063);
    guest.write_u64(0x4000 + 511 * 8, 0x9063);
    guest.write_u64(0x9ff8, 0x55);
    let mut debugger = Debugger::new(guest);
    let bytes = debugger.ask("mfffffffffffffff8,10");
    assert_eq!(bytes, "5500000000000000");
}

#[test]
fn a_program_with_isolated_page_tables_does_not_hide_the_kernel() {
    let mut guest = SimulatedGuest::x86_64();
    // The tables of user mode follow those of the kernel, and do not contain it.
    guest.write_u64(0x6000 + 511 * 8, 0x2063);
    for vcpu in [0, 1] {
        guest.set(vcpu, "cr3", 0x7000);
    }
    guest.write_u64(0x9000, 0x55);
    guest.set(0, "cs", 0x33);
    let mut debugger = Debugger::new(guest);
    assert_eq!(debugger.ask(&format!("m{FUNCTION:x},1")), "55");
    // Without the isolation, these are the only tables.
    debugger.guest.set(0, "cs", 0x10);
    let mut debugger = Debugger::new(debugger.guest);
    let no_memory = "E.the guest has no memory at this address";
    assert_eq!(debugger.ask(&format!("m{FUNCTION:x},1")), no_memory);
}
