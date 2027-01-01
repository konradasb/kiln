use proptest::prelude::*;

use super::*;
use crate::hexadecimal::{decode, encode};
use crate::{Access, HardwareBreakpoint};
use simulated_guest::{KERNEL, SimulatedGuest};

mod commands;
mod simulated_guest;
mod traps;

/// A debugger with its session and its guest.
struct Debugger {
    session: Session,
    guest: SimulatedGuest,
    replies: Incoming,
}

impl Debugger {
    /// Attaches to a guest, like GDB.
    fn new(mut guest: SimulatedGuest) -> Self {
        let session = Session::new(&mut guest);
        let mut debugger = Self {
            session,
            guest,
            replies: Incoming::default(),
        };
        let features = debugger.ask("qSupported:swbreak+;hwbreak+;error-message+");
        assert!(features.starts_with("PacketSize=4000;QStartNoAckMode+;"));
        assert_eq!(debugger.ask("QStartNoAckMode"), "OK");
        debugger
    }

    /// Sends a command, and returns the request for the VMM.
    fn request(&mut self, body: &str) -> Option<Request> {
        self.session.receive(&packet(body.as_bytes()));
        self.session.next_request(&mut self.guest).unwrap()
    }

    /// Returns the next reply.
    fn reply(&mut self) -> Option<String> {
        self.replies.push(self.session.output());
        self.session.sent(self.session.output().len());
        match self.replies.next().unwrap()? {
            Received::Packet(body) => Some(String::from_utf8(body).unwrap()),
            other => panic!("not a packet: {other:?}"),
        }
    }

    /// Sends a command, and returns the reply.
    fn ask(&mut self, body: &str) -> String {
        assert_eq!(self.request(body), None);
        self.reply().unwrap()
    }

    /// Lets the guest continue, and returns the hardware breakpoints.
    fn run(&mut self, body: &str) -> (Vec<VcpuRun>, Vec<HardwareBreakpoint>) {
        match self.request(body) {
            Some(Request::Run { vcpus, hardware }) => (vcpus, hardware),
            other => panic!("the guest does not run: {other:?}, {:?}", self.reply()),
        }
    }

    /// Stops the guest at a trap of a vCPU.
    fn trap(&mut self, vcpu: usize, trap: Trap) -> Option<Request> {
        self.session
            .stopped(&mut self.guest, Stop::Trap, &[(vcpu, trap)])
    }
}

const fn run(vcpu: usize, motion: Motion) -> VcpuRun {
    VcpuRun {
        vcpu,
        motion,
        exception: None,
    }
}

const INT3: Trap = Trap::X86_64 {
    exception: 3,
    dr6: 0,
};
/// A trap at the end of a single step of a debugger in the guest.
const OWN_STEP: Trap = Trap::X86_64 {
    exception: 1,
    dr6: 1 << 14,
};
const BRK: Trap = Trap::Aarch64 {
    syndrome: 0xf200_0000,
    address: 0,
};

/// The address of the instruction that the breakpoints replace.
const FUNCTION: u64 = KERNEL + 0x9000;

#[test]
fn a_debugger_reads_and_changes_the_guest() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    let stop = debugger.ask("?");
    assert!(
        stop.starts_with("T05thread:1;6:0000000000000000;7:"),
        "{stop}"
    );
    assert!(stop.ends_with("10:00800080ffffffff;"), "{stop}");
    assert_eq!(debugger.ask("qAttached"), "1");
    assert_eq!(debugger.ask("qfThreadInfo"), "m1,2");
    assert_eq!(debugger.ask("qsThreadInfo"), "l");
    assert_eq!(debugger.ask("T2"), "OK");
    assert_eq!(debugger.ask("T3"), "E.the value or the register is invalid");
    let name = decode(debugger.ask("qThreadExtraInfo,2").as_bytes()).unwrap();
    assert_eq!(name, b"vCPU 1");

    assert_eq!(debugger.ask("Hg2"), "OK");
    assert_eq!(debugger.ask("P0=efbeadde00000000"), "OK");
    assert_eq!(debugger.ask("p0"), "efbeadde00000000");
    assert!(debugger.ask("g").starts_with("efbeadde00000000"));
    assert_eq!(debugger.guest.value(1, "rax"), 0xdead_beef);
    assert_eq!(debugger.guest.value(0, "rax"), 0);
    // The value of `cr0` is invalid, and has no effect.
    let refused = debugger.ask("P4c=ffffffffffffffff");
    assert_eq!(refused, "E.the hypervisor has rejected the request");
    assert_eq!(debugger.guest.value(1, "cr0"), 1 << 31 | 1);

    let address = format!("{FUNCTION:x}");
    assert_eq!(debugger.ask(&format!("M{address},2:a5b6")), "OK");
    assert_eq!(debugger.ask(&format!("m{address},4")), "a5b60000");
    assert_eq!(debugger.guest.bytes(0x9000), [0xa5, 0xb6]);
    // The memory ends after 1 MiB, although the page has 2 MiB.
    assert_eq!(
        debugger.ask(&format!("m{:x},8", KERNEL + 0xf_fffc)),
        "00000000"
    );
    let no_memory = "E.the guest has no memory at this address";
    assert_eq!(debugger.ask("m1000,8"), no_memory);
    assert_eq!(debugger.ask(&format!("M{address},0:")), "OK");
}

#[test]
fn the_description_arrives_in_parts() {
    let mut debugger = Debugger::new(SimulatedGuest::aarch64());
    let mut document = String::new();
    loop {
        let range = format!("{:x},200", document.len());
        let part = debugger.ask(&format!("qXfer:features:read:target.xml:{range}"));
        document.push_str(&part[1..]);
        if part.starts_with('l') {
            break;
        }
    }
    assert!(document.ends_with("</target>\n"));
    assert_eq!(debugger.ask("vMustReplyEmpty"), "");
    assert_eq!(debugger.ask("qXfer:features:read:other.xml:0,100"), "");
}

#[test]
fn a_breakpoint_exists_in_memory_only_while_the_guest_runs() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    debugger.guest.write_u64(0x9000, 0x55);
    assert_eq!(debugger.ask(&format!("Z0,{FUNCTION:x},1")), "OK");
    assert_eq!(debugger.guest.bytes(0x9000), [0x55]);

    let (vcpus, hardware) = debugger.run("vCont;c");
    assert_eq!(vcpus, [run(0, Motion::Continue), run(1, Motion::Continue)]);
    assert_eq!(hardware, []);
    assert_eq!(debugger.guest.bytes(0x9000), [0xcc]);

    debugger.guest.set(1, "rip", FUNCTION);
    assert_eq!(debugger.trap(1, INT3), None);
    assert_eq!(debugger.guest.bytes(0x9000), [0x55]);
    let stop = debugger.reply().unwrap();
    assert!(stop.starts_with("T05thread:2;"), "{stop}");
    assert!(stop.ends_with("swbreak:;"), "{stop}");

    // GDB removes the breakpoint, executes the instruction, and sets the breakpoint again.
    assert_eq!(debugger.ask(&format!("z0,{FUNCTION:x},1")), "OK");
    let (vcpus, _) = debugger.run("vCont;s:2");
    assert_eq!(vcpus, [run(1, Motion::Step)]);
    assert_eq!(debugger.guest.bytes(0x9000), [0x55]);
    assert_eq!(
        debugger.trap(
            1,
            Trap::X86_64 {
                exception: 1,
                dr6: 1 << 14
            }
        ),
        None
    );
    let stop = debugger.reply().unwrap();
    assert!(
        stop.starts_with("T05thread:2;") && !stop.contains("break"),
        "{stop}"
    );
}

#[test]
fn the_guest_keeps_its_own_breakpoints() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    debugger.run("c");
    let Some(Request::Run { vcpus, .. }) = debugger.trap(1, INT3) else {
        panic!("the guest does not continue");
    };
    assert_eq!(vcpus[0], run(0, Motion::Continue));
    assert_eq!(vcpus[1].exception, Some(Exception::Breakpoint));
    assert_eq!(debugger.reply(), None);
    let Some(Request::Run { vcpus, .. }) = debugger.trap(0, OWN_STEP) else {
        panic!("the guest does not continue");
    };
    assert_eq!(vcpus[0].exception, Some(Exception::Debug(1 << 14)));
    assert_eq!(vcpus[1].exception, None);

    let mut debugger = Debugger::new(SimulatedGuest::aarch64());
    debugger.run("c");
    assert!(debugger.trap(0, BRK).is_some());
    assert_eq!(debugger.guest.value(0, "pc"), 0x4200);
    assert_eq!(debugger.guest.value(0, "ELR_EL1"), 0x8000);
}

#[test]
fn a_pause_stops_a_guest_at_its_own_breakpoint() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    debugger.run("c");
    let traps = [(0, INT3), (1, OWN_STEP)];
    let session = &mut debugger.session;
    let request = session.stopped(&mut debugger.guest, Stop::Pause, &traps);
    assert_eq!(request, None);
    assert!(debugger.reply().unwrap().starts_with("T02"));
    // The guest reaches its `int3` again, and must not lose the other exception.
    let (vcpus, _) = debugger.run("c");
    assert_eq!(vcpus[0].exception, None);
    assert_eq!(vcpus[1].exception, Some(Exception::Debug(1 << 14)));
}

#[test]
fn a_breakpoint_before_paging_uses_the_hardware() {
    let mut guest = SimulatedGuest::x86_64();
    guest.set(0, "cr3", 0x5000);
    guest.set(1, "cr3", 0x5000);
    let mut debugger = Debugger::new(guest);
    let set = |address: u64| format!("Z0,{address:x},1");
    for number in 0..4 {
        assert_eq!(debugger.ask(&set(FUNCTION + number)), "OK");
    }
    assert_eq!(debugger.ask(&set(FUNCTION + 4)), "E.too many breakpoints");
    let (_, hardware) = debugger.run("c");
    assert_eq!(hardware.len(), 4);
    let first = HardwareBreakpoint {
        address: FUNCTION,
        length: 1,
        access: Access::Execute,
    };
    assert_eq!(hardware[0], first);
    // The kernel is mapped at this stop. The debugger does not notice the difference.
    debugger.guest.set(0, "cr3", 0x1000);
    assert_eq!(
        debugger.trap(
            0,
            Trap::X86_64 {
                exception: 1,
                dr6: 1
            }
        ),
        None
    );
    assert!(debugger.reply().unwrap().ends_with("swbreak:;"));

    // A watchpoint takes the place of a breakpoint.
    assert_eq!(debugger.ask(&format!("Z2,{FUNCTION:x},8")), "OK");
    let (_, hardware) = debugger.run("c");
    assert_eq!(hardware.len(), 1);
    assert_eq!(debugger.guest.bytes(0x9000), [0xcc; 4]);
}

#[test]
fn a_lost_place_is_reported() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    for number in 0..5 {
        assert_eq!(debugger.ask(&format!("Z0,{:x},1", FUNCTION + number)), "OK");
    }
    // The debugger may change registers at any stop.
    assert_eq!(debugger.ask("P4e=0050000000000000"), "OK");
    assert_eq!(debugger.ask("Hg2"), "OK");
    assert_eq!(debugger.ask("P4e=0050000000000000"), "OK");
    debugger.run("c");
    let text = debugger.reply().unwrap();
    let text = String::from_utf8(decode(&text.as_bytes()[1..]).unwrap()).unwrap();
    let expected = "Kiln cannot set the breakpoint at 0xffffffff80009004 at the moment.\n";
    assert_eq!(text, expected);
}

#[test]
fn watchpoints_of_several_vcpus_are_reported_one_after_another() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    assert_eq!(debugger.ask(&format!("Z3,{FUNCTION:x},8")), "");
    assert_eq!(debugger.ask(&format!("Z2,{FUNCTION:x},8")), "OK");
    assert_eq!(debugger.ask(&format!("Z4,{:x},4", FUNCTION + 16)), "OK");
    debugger.run("c");
    let written = |slot: u32| Trap::X86_64 {
        exception: 1,
        dr6: 1 << slot,
    };
    let traps = [(0, written(1)), (1, written(0))];
    assert_eq!(
        debugger
            .session
            .stopped(&mut debugger.guest, Stop::Trap, &traps),
        None
    );
    let stop = debugger.reply().unwrap();
    assert!(stop.starts_with("T05thread:1;"), "{stop}");
    assert!(stop.ends_with("awatch:ffffffff80009010;"), "{stop}");
    // The other access has happened too.
    let stop = debugger.ask("vCont;c");
    assert!(stop.starts_with("T05thread:2;"), "{stop}");
    assert!(stop.ends_with(";watch:ffffffff80009000;"), "{stop}");
    debugger.run("vCont;c");
}

#[test]
fn a_step_on_arm_masks_interrupts() {
    let step = Trap::Aarch64 {
        syndrome: 0xca00_0022,
        address: 0,
    };
    let mut debugger = Debugger::new(SimulatedGuest::aarch64());
    debugger.guest.write_u64(0x8000, 0xd503_201f);
    debugger.run("vCont;s:1;c");
    assert_eq!(debugger.guest.value(0, "cpsr"), 0xc5);
    assert_eq!(debugger.guest.value(1, "cpsr"), 0x5);
    debugger.guest.set(0, "pc", 0x8004);
    assert_eq!(debugger.trap(0, step), None);
    assert_eq!(debugger.guest.value(0, "cpsr"), 0x5);
    debugger.reply();

    // The instruction causes an exception.
    debugger.run("vCont;s:1");
    debugger.guest.set(0, "ELR_EL1", 0x8004);
    debugger.guest.set(0, "SPSR_EL1", 0xc5);
    debugger.guest.set(0, "cpsr", 0x3c5);
    debugger.guest.set(0, "pc", 0x4200);
    debugger.trap(0, step);
    assert_eq!(debugger.guest.value(0, "SPSR_EL1"), 0x5);
    assert_eq!(debugger.guest.value(0, "cpsr"), 0x3c5);

    // The first instruction after the exception vectors is not in a handler.
    let mut debugger = Debugger::new(SimulatedGuest::aarch64());
    debugger.run("vCont;s:1");
    assert_eq!(debugger.guest.value(0, "cpsr"), 0xc5);
    debugger.guest.set(0, "pc", 0x4800);
    debugger.trap(0, step);
    assert_eq!(debugger.guest.value(0, "cpsr"), 0x5);

    // A step in the exception vectors, which the guest has entered for another instruction.
    let mut guest = SimulatedGuest::aarch64();
    guest.set(0, "pc", 0x4200);
    guest.set(0, "ELR_EL1", 0x9000);
    guest.set(0, "SPSR_EL1", 0xc5);
    let mut debugger = Debugger::new(guest);
    debugger.run("vCont;s:1");
    assert_eq!(debugger.guest.value(0, "cpsr"), 0xc5);
    debugger.guest.set(0, "pc", 0x4204);
    debugger.trap(0, step);
    assert_eq!(debugger.guest.value(0, "cpsr"), 0x5);
    assert_eq!(debugger.guest.value(0, "SPSR_EL1"), 0xc5);

    // `mrs x0, DAIF` shows the mask to the guest.
    let mut debugger = Debugger::new(SimulatedGuest::aarch64());
    debugger.guest.write_u64(0x8000, 0xd53b_4220);
    debugger.run("vCont;s:1");
    assert_eq!(debugger.guest.value(0, "cpsr"), 0x5);
}

#[test]
fn watchpoints_on_arm_report_the_accessed_address() {
    let mut debugger = Debugger::new(SimulatedGuest::aarch64());
    assert_eq!(debugger.ask("Z2,9004,4"), "OK");
    assert_eq!(debugger.ask("Z3,a000,8"), "OK");
    assert_eq!(
        debugger.ask("Z0,9002,4"),
        "E.the value or the register is invalid"
    );
    for (address, expected) in [
        (0x9006, "watch:9006;"),
        // A wide access that starts before the watched memory.
        (0x9000, "watch:9004;"),
        (0xa000, "rwatch:a000;"),
    ] {
        debugger.run("c");
        debugger.trap(
            1,
            Trap::Aarch64 {
                syndrome: 0xd200_0061,
                address,
            },
        );
        let stop = debugger.reply().unwrap();
        assert!(stop.ends_with(expected), "{stop}");
    }
}

#[test]
fn a_running_guest_can_be_interrupted() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    debugger.run("c");
    assert_eq!(debugger.ask("g"), "E01");
    debugger.session.receive(b"\x03");
    let request = debugger.session.next_request(&mut debugger.guest);
    assert_eq!(request, Ok(Some(Request::Pause)));
    debugger
        .session
        .stopped(&mut debugger.guest, Stop::Pause, &[]);
    assert!(debugger.reply().unwrap().starts_with("T02thread:1;"));
    // The debugger has sent it too late.
    debugger.session.receive(b"\x03");
    assert_eq!(debugger.session.next_request(&mut debugger.guest), Ok(None));
}

#[test]
fn a_crash_a_reboot_and_the_end_are_reported() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    debugger.ask(&format!("Z0,{FUNCTION:x},1"));
    debugger.run("c");
    debugger
        .session
        .stopped(&mut debugger.guest, Stop::Panic, &[]);
    assert!(debugger.reply().unwrap().starts_with("T06thread:1;"));
    debugger.run("c");
    // The memory has other contents after a reboot.
    debugger.guest.write_u64(0x9000, 0x90);
    debugger
        .session
        .stopped(&mut debugger.guest, Stop::Reboot, &[]);
    assert!(debugger.reply().unwrap().starts_with("T05thread:1;"));
    assert_eq!(debugger.guest.bytes(0x9000), [0x90]);
    debugger.run("c");
    debugger.session.exited(Exit::PoweredOff);
    assert_eq!(debugger.reply().unwrap(), "W00");
    assert_eq!(debugger.request("?"), None);
    assert_eq!(debugger.reply(), None);
}

#[test]
fn a_debugger_detaches_or_kills() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    assert_eq!(debugger.request("D"), Some(Request::Detach));
    assert_eq!(debugger.reply().unwrap(), "OK");
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    assert_eq!(debugger.request("vKill;1"), Some(Request::Kill));
    assert_eq!(debugger.reply().unwrap(), "OK");
}

#[test]
fn a_detachment_returns_pending_exceptions() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    debugger.ask(&format!("Z0,{FUNCTION:x},1"));
    debugger.run("c");
    debugger.guest.set(0, "rip", FUNCTION);
    // The report concerns the breakpoint of the debugger, and not the other vCPU.
    let traps = [(0, INT3), (1, OWN_STEP)];
    let session = &mut debugger.session;
    let request = session.stopped(&mut debugger.guest, Stop::Trap, &traps);
    assert_eq!(request, None);
    assert!(debugger.reply().unwrap().ends_with("swbreak:;"));
    assert_eq!(debugger.request("D"), Some(Request::Detach));
    let exceptions = debugger.session.detach(&mut debugger.guest, None);
    assert_eq!(exceptions, [(1, Exception::Debug(1 << 14))].into());
}

#[test]
fn a_lost_connection_returns_the_exceptions_of_an_unused_request() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    debugger.guest.write_u64(0x9000, 0x55);
    debugger.ask(&format!("Z0,{FUNCTION:x},1"));
    debugger.run("c");
    // The guest has caused both traps for itself. It reaches its `int3` again.
    let traps = [(0, INT3), (1, OWN_STEP)];
    let session = &mut debugger.session;
    let request = session.stopped(&mut debugger.guest, Stop::Trap, &traps);
    assert!(matches!(request, Some(Request::Run { .. })), "{request:?}");
    let exceptions = debugger.session.detach(&mut debugger.guest, request);
    assert_eq!(exceptions, [(1, Exception::Debug(1 << 14))].into());
    assert_eq!(debugger.guest.bytes(0x9000), [0x55]);
    // Commands that arrived before the end have no effect.
    assert_eq!(debugger.request("c"), None);
}

#[test]
fn a_person_can_use_physical_addresses() {
    let mut debugger = Debugger::new(SimulatedGuest::x86_64());
    debugger.guest.write_u64(0x9000, 0x1234);
    let mut monitor = |text: &str| {
        let command = String::from_utf8(encode(text.as_bytes())).unwrap();
        let reply = debugger.ask(&format!("qRcmd,{command}"));
        String::from_utf8(decode(reply.as_bytes()).unwrap()).unwrap()
    };
    assert!(monitor("help").contains("monitor translate"));
    let translated = monitor("translate 0xffffffff80009000");
    assert_eq!(
        translated,
        "0xffffffff80009000 is at the physical address 0x9000\n"
    );
    assert_eq!(monitor("translate 0x10"), "0x10 is not mapped\n");
    assert_eq!(monitor("translate x"), "invalid address: x\n");
    monitor("memory physical");
    assert_eq!(debugger.ask("m9000,2"), "3412");
    assert_eq!(debugger.ask("M9000,1:ff"), "OK");
    assert_eq!(debugger.guest.bytes(0x9000), [0xff]);
}

#[test]
fn packets_are_acknowledged_until_the_debugger_turns_this_off() {
    let mut guest = SimulatedGuest::x86_64();
    let mut session = Session::new(&mut guest);
    session.receive(b"+$qC#b4$qC#00-");
    assert_eq!(session.next_request(&mut guest), Ok(None));
    assert_eq!(session.output(), b"+$QC1#c5-$QC1#c5");
}

proptest! {
    /// Neither the debugger nor the guest can cause a panic, and the original instructions are in
    /// memory at each stop.
    #[test]
    fn any_commands_and_traps_are_accepted(
        is_arm: bool,
        steps in proptest::collection::vec(
            ("[?gGpPmMXzZHTcsD]|vCont;[cs](:[0-3])?(;c)?|qRcmd,|Z[0-4],",
             "[0-9a-f]{0,16}[,=:]?[0-9a-f]{0,8}", any::<u32>(), 0..8_u64),
            0..40,
        ),
    ) {
        let mut guest =
            if is_arm { SimulatedGuest::aarch64() } else { SimulatedGuest::x86_64() };
        let mut session = Session::new(&mut guest);
        for (command, arguments, syndrome, dr6) in steps {
            session.receive(&packet(format!("{command}{arguments}").as_bytes()));
            let mut request = session.next_request(&mut guest).unwrap();
            for _ in 0..3 {
                if request.is_none() {
                    break;
                }
                let trap = if is_arm {
                    Trap::Aarch64 { syndrome, address: dr6 }
                } else {
                    Trap::X86_64 { exception: syndrome & 3, dr6 }
                };
                request = session.stopped(&mut guest, Stop::Trap, &[(0, trap)]);
            }
            if session.is_running() {
                session.stopped(&mut guest, Stop::Pause, &[]);
            }
            prop_assert!(!session.is_running());
            session.sent(usize::MAX);
        }
        let exceptions = session.detach(&mut guest, None);
        prop_assert!(!exceptions.values().any(|exception| *exception == Exception::Breakpoint));
    }
}
