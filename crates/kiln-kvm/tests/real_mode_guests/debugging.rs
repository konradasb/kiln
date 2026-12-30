//! Tests of the traps for a debugger.

use kiln_debugger::{Access as Watched, Exception, HardwareBreakpoint, Motion, Trap};
use kiln_hypervisor::{Debugging, VcpuStop};
use kiln_units::GuestAddress;

use crate::guest::{Access, CODE, END, Guest, Recorder};

/// The number of the exception that a breakpoint instruction causes.
const BREAKPOINT: u32 = 3;

/// The number of the exception of steps, hardware breakpoints and watchpoints.
const DEBUG: u32 = 1;

/// The bit of DR6 for a single step.
const STEP: u64 = 1 << 14;

/// The instruction `int3`.
const INT3: u8 = 0xcc;

/// The instruction `iret`.
const IRET: u8 = 0xcf;

/// Settings without steps and hardware breakpoints.
const CONTINUE: Debugging = Debugging {
    motion: Motion::Continue,
    hardware: &[],
    exception: None,
};

impl Guest {
    /// Runs the guest with these settings until a trap. Returns the exception, the relevant bits
    /// of DR6, and the offset of the next instruction.
    fn run_to_trap(&mut self, debugging: &Debugging) -> (u32, u64, u64) {
        self.vcpu.set_debugging(Some(debugging)).unwrap();
        let stop = self.vcpu.run(&Recorder::default()).unwrap();
        let VcpuStop::Trap(Trap::X86_64 { exception, dr6 }) = stop else {
            unreachable!("not a trap: {stop:?}");
        };
        let rip = self.vcpu.general_registers().unwrap().rip;
        (exception, dr6 & 0x400f, rip - CODE.as_u64())
    }

    /// Writes an exception handler that writes to a port, and ends with an instruction of one byte.
    fn write_handler(&self, exception: u32, address: u16, port: u8, last: u8) {
        let entry = [address.to_le_bytes(), [0, 0]].concat();
        let entry_address = GuestAddress::new(u64::from(exception) * 4);
        self.memory.write_bytes(entry_address, &entry).unwrap();
        let handler = [0xe6, port, last]; // out PORT, al
        let address = GuestAddress::new(address.into());
        self.memory.write_bytes(address, &handler).unwrap();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_debugger_stops_at_instructions_and_accesses() {
    let mut guest = Guest::new(&[
        &[0x90, 0x90],             // nop; nop
        &[0xa2, 0x00, 0x30],       // mov [0x3000], al
        &[0xa0, 0x02, 0x30],       // mov al, [0x3002]
        &[0xe6, 0x10, 0x90, 0xcc], // out 0x10, al; nop; int3
        END,
    ]);
    let step = Debugging {
        motion: Motion::Step,
        ..CONTINUE
    };
    assert_eq!(guest.run_to_trap(&step), (DEBUG, STEP, 1));
    let hardware = |address, length, access| HardwareBreakpoint {
        address,
        length,
        access,
    };
    let breakpoints = [
        hardware(CODE.as_u64() + 2, 1, Watched::Execute),
        hardware(0x3000, 1, Watched::Write),
        hardware(0x3002, 2, Watched::ReadWrite),
    ];
    let run = Debugging {
        hardware: &breakpoints,
        ..CONTINUE
    };
    assert_eq!(guest.run_to_trap(&run), (DEBUG, 1, 2));
    // An execution breakpoint stops the vCPU before the instruction, and the others after it.
    let without_first = [
        hardware(0x3000, 1, Watched::Write),
        hardware(0x3002, 2, Watched::ReadWrite),
    ];
    let run = Debugging {
        hardware: &without_first,
        ..CONTINUE
    };
    assert_eq!(guest.run_to_trap(&run), (DEBUG, 1, 5));
    assert_eq!(guest.run_to_trap(&run), (DEBUG, 2, 8));
    // A step over an instruction that needs a device.
    assert_eq!(guest.run_to_trap(&step), (DEBUG, STEP, 10));
    assert_eq!(guest.run_to_trap(&CONTINUE), (BREAKPOINT, 0, 11));

    // Without a debugger, the guest handles its own exceptions.
    guest.vcpu.set_debugging(None).unwrap();
    let mut registers = guest.vcpu.general_registers().unwrap();
    registers.rip += 1;
    guest.vcpu.set_general_registers(&registers).unwrap();
    assert_eq!(guest.run(), []);
}

#[test]
#[ignore = "needs a lab host"]
fn an_exception_returns_to_the_guest() {
    // The handlers are at 0x4000 and 0x4010, and write to different ports.
    let mut guest = Guest::new(&[&[0xcc, 0x90], END]);
    guest.write_handler(BREAKPOINT, 0x4000, 0x11, INT3);
    guest.write_handler(DEBUG, 0x4010, 0x12, INT3);
    assert_eq!(guest.run_to_trap(&CONTINUE), (BREAKPOINT, 0, 0));
    for (exception, port) in [
        (Exception::Breakpoint, 0x11),
        (Exception::Debug(STEP), 0x12),
    ] {
        let debugging = Debugging {
            exception: Some(exception),
            ..CONTINUE
        };
        guest.vcpu.set_debugging(Some(&debugging)).unwrap();
        let devices = Recorder::default();
        // The handler ends with a breakpoint instruction.
        let stop = guest.vcpu.run(&devices).unwrap();
        assert!(matches!(stop, VcpuStop::Trap(_)), "{stop:?}");
        let accesses = devices.0.into_inner().unwrap();
        assert_eq!(accesses, [Access::PortWrite(port, vec![0])]);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn an_exception_outlives_the_settings_of_the_debugger() {
    let mut guest = Guest::new(&[&[0x90], END]);
    guest.write_handler(DEBUG, 0x4010, 0x12, IRET);
    let step = Debugging {
        motion: Motion::Step,
        ..CONTINUE
    };
    assert_eq!(guest.run_to_trap(&step), (DEBUG, STEP, 1));
    let debugging = Debugging {
        exception: Some(Exception::Debug(STEP)),
        ..CONTINUE
    };
    guest.vcpu.set_debugging(Some(&debugging)).unwrap();
    guest.vcpu.set_debugging(None).unwrap();
    assert_eq!(guest.run(), [Access::PortWrite(0x12, vec![0])]);
}
