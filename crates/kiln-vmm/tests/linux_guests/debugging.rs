//! A debugger of the guest kernel, in a VM with a confined control thread.

mod gdb_client;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use kiln_confinement::ThreadKind;
use kiln_error_codes::ErrorCode;
use kiln_spec::{OnPanic, OnReboot, SerialOutput, VmSpec, VsockSpec};
use kiln_vmm::{Action, DumpTarget, StopReason, Vm, VmState};

use crate::confined_vm::{ConfinedVm, PATIENCE};
use crate::dumps::CoreFile;
use crate::machine::spec_with_root;
use crate::panics::spec_with_panic;
use crate::scratch_file::ScratchFile;
use crate::vsock::ask;
use gdb_client::{FIRST_ARGUMENT, GdbClient, thread_of};

/// The size of a breakpoint in the commands of GDB: one byte on x86-64, and an instruction
/// on aarch64.
const INSTRUCTION: usize = if cfg!(target_arch = "x86_64") { 1 } else { 4 };

/// The position of the first argument of a system call in the saved registers of its program.
const SAVED_ARGUMENT: u64 = if cfg!(target_arch = "x86_64") { 112 } else { 0 };

/// The kernel function of the system call `sethostname`, which [`COMMAND`] uses exactly once.
const FUNCTION: &str = if cfg!(target_arch = "x86_64") {
    "__x64_sys_sethostname"
} else {
    "__arm64_sys_sethostname"
};

/// A command that calls [`FUNCTION`].
const COMMAND: &str = "busybox hostname debugged && echo SET";

/// The output of the command.
const OUTPUT: &str = "SET\n\nexit 0\n";

/// The breakpoint instruction in the shell notation for bytes.
const BREAKPOINT: &str = if cfg!(target_arch = "x86_64") {
    r"\314"
} else {
    r"\000\000\040\324"
};

/// Returns a spec with vCPUs, and a socket for commands.
fn spec(socket: &Path, vcpu_count: u32) -> VmSpec {
    let mut spec = spec_with_root();
    spec.cpu.count = vcpu_count;
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.lifecycle.on_reboot = OnReboot::Restart;
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.to_owned()),
        ..VsockSpec::default()
    });
    spec
}

/// Moves a VM to a confined thread. The VM can already run.
fn confine(vm: Vm) -> ConfinedVm {
    ConfinedVm::new(vm, ThreadKind::Control)
}

/// Starts a VM.
fn start(spec: VmSpec) -> ConfinedVm {
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    confine(vm)
}

/// Returns the address of a function of the kernel. The kernel does not randomise its address.
fn address_of(socket: &Path, function: &str) -> u64 {
    let command = format!("busybox grep ' {function}$' /proc/kallsyms");
    let line = ask(socket, &command);
    let digits = line.split_once(' ').unwrap().0;
    u64::from_str_radix(digits, 16).unwrap()
}

/// Runs a command in the guest without waiting for it.
fn ask_later(socket: &Path, command: &str) -> JoinHandle<String> {
    let (socket, command): (PathBuf, _) = (socket.to_owned(), command.to_owned());
    thread::spawn(move || ask(&socket, &command))
}

/// Waits until the VM has no debugger.
fn wait_for_detachment(vm: &ConfinedVm) {
    let deadline = Instant::now() + PATIENCE;
    while vm.call(|vm| vm.has_debugger()) {
        assert!(Instant::now() < deadline, "the debugger is still attached");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_debugger_stops_a_running_guest_at_breakpoints() {
    let socket = ScratchFile::new("debugger-breakpoints");
    let vm = start(spec(socket.path(), 1));
    let function = address_of(socket.path(), FUNCTION);
    let mut gdb = GdbClient::attach(&vm);
    assert_eq!(vm.call(|vm| vm.state()), VmState::Paused);
    assert!(gdb.ask("?").starts_with("T05thread:1;"));
    let code = gdb.memory(function);

    gdb.expect_ok(&format!("Z0,{function:x},{INSTRUCTION}"));
    gdb.send("vCont;c");
    let answer = ask_later(socket.path(), COMMAND);
    let report = gdb.wait_for_stop();
    assert!(report.starts_with("T05thread:1;"), "{report}");
    assert!(report.contains("swbreak:;"), "{report}");
    assert_eq!(gdb.program_counter(), function);
    // The breakpoint is not visible to the debugger.
    assert_eq!(gdb.memory(function), code);
    gdb.expect_ok(&format!("z0,{function:x},{INSTRUCTION}"));

    // The function reads the argument of the system call.
    let argument = gdb.register(FIRST_ARGUMENT) + SAVED_ARGUMENT;
    gdb.expect_ok(&format!("Z4,{argument:x},8"));
    let report = gdb.go_on();
    assert!(report.contains("awatch:"), "{report}");
    let after = gdb.program_counter();
    assert!((function..function + 0x100).contains(&after), "{after:#x}");
    gdb.expect_ok(&format!("z4,{argument:x},8"));

    gdb.expect_ok(&format!("Z1,{function:x},{INSTRUCTION}"));
    gdb.send("vCont;c");
    assert_eq!(answer.join().unwrap(), OUTPUT);
    let answer = ask_later(socket.path(), COMMAND);
    let report = gdb.wait_for_stop();
    assert!(report.contains("hwbreak:;"), "{report}");
    assert_eq!(gdb.program_counter(), function);
    gdb.expect_ok(&format!("z1,{function:x},{INSTRUCTION}"));

    // Steps stay in the function, and do not end in an interrupt handler.
    let mut previous = function;
    for _ in 0..3 {
        gdb.send("vCont;s:1");
        let report = gdb.wait_for_stop();
        assert!(report.starts_with("T05thread:1;"), "{report}");
        let next = gdb.program_counter();
        assert!((previous + 1..=previous + 16).contains(&next), "{next:#x}");
        previous = next;
    }

    gdb.expect_ok("D");
    gdb.expect_end(None);
    assert_eq!(answer.join().unwrap(), OUTPUT);
    assert_eq!(vm.call(|vm| vm.state()), VmState::Running);
    assert_eq!(GdbClient::attach(&vm).memory(function), code);
}

#[test]
#[ignore = "needs a lab host"]
fn every_vcpu_is_a_thread_of_the_debugger() {
    let socket = ScratchFile::new("debugger-threads");
    let vm = start(spec(socket.path(), 4));
    let function = address_of(socket.path(), FUNCTION);
    let mut gdb = GdbClient::attach(&vm);
    assert_eq!(gdb.ask("qfThreadInfo"), "m1,2,3,4");
    for thread in 1..=4 {
        gdb.expect_ok(&format!("Hg{thread}"));
        assert_ne!(gdb.program_counter(), 0);
    }
    let breakpoint = format!("0,{function:x},{INSTRUCTION}");
    gdb.expect_ok(&format!("Z{breakpoint}"));
    let command = format!("for i in 1 2 3 4 5 6 7 8; do {{ {COMMAND}; }} & done; wait");
    let answer = ask_later(socket.path(), &command);
    let mut threads = BTreeSet::new();
    // All programs reach the breakpoint, also those that do so at the same time.
    for _ in 0..8 {
        let report = gdb.go_on();
        assert!(report.contains("swbreak:;"), "{report}");
        assert_eq!(gdb.program_counter(), function);
        let thread = thread_of(&report).to_owned();
        gdb.expect_ok(&format!("z{breakpoint}"));
        gdb.send(&format!("vCont;s:{thread}"));
        let report = gdb.wait_for_stop();
        assert_eq!(thread_of(&report), thread, "{report}");
        assert_ne!(gdb.program_counter(), function);
        gdb.expect_ok(&format!("Z{breakpoint}"));
        threads.insert(thread);
    }
    println!("stops of the threads {threads:?}");
    gdb.send("vCont;c");
    let output = "SET\n".repeat(8);
    assert_eq!(answer.join().unwrap(), format!("{output}\nexit 0\n"));

    gdb.interrupt();
    let report = gdb.wait_for_stop();
    assert!(report.starts_with("T02"), "{report}");

    // The guest also loses the breakpoint if the debugger disappears.
    gdb.send("vCont;c");
    drop(gdb);
    wait_for_detachment(&vm);
    assert_eq!(ask(socket.path(), COMMAND), OUTPUT);
}

#[test]
#[ignore = "needs a lab host"]
fn a_debugger_changes_floating_point_and_vector_registers() {
    let socket = ScratchFile::new("debugger-vectors");
    let vm = start(spec(socket.path(), 1));
    assert_eq!(ask(socket.path(), "true"), "\nexit 0\n");
    let mut gdb = GdbClient::attach(&vm);
    // The first and the last vector register, a control register and, on x86-64, a register of the
    // floating-point stack.
    let changes: &[(usize, &str)] = if cfg!(target_arch = "x86_64") {
        &[
            (42, "00112233445566778899aabbccddeeff"),
            (57, "ffeeddccbbaa99887766554433221100"),
            (58, "801f0000"),
            (24, "0000000000000080ff3f"),
        ]
    } else {
        &[
            (34, "00112233445566778899aabbccddeeff"),
            (65, "ffeeddccbbaa99887766554433221100"),
            (66, "10000000"),
        ]
    };
    let old: Vec<_> = changes
        .iter()
        .map(|(number, _)| gdb.ask(&format!("p{number:x}")))
        .collect();
    for (number, value) in changes {
        gdb.expect_ok(&format!("P{number:x}={value}"));
    }
    // The registers contain the values after the vCPU has run.
    gdb.send("vCont;s:1");
    gdb.wait_for_stop();
    for ((number, value), old) in changes.iter().zip(old) {
        assert_eq!(gdb.ask(&format!("p{number:x}")), *value, "{number}");
        gdb.expect_ok(&format!("P{number:x}={old}"));
    }
    gdb.expect_ok("D");
    gdb.expect_end(None);
    assert_eq!(ask(socket.path(), COMMAND), OUTPUT);
}

#[test]
#[ignore = "needs a lab host"]
fn a_debugger_controls_when_the_guest_runs() {
    let socket = ScratchFile::new("debugger-control");
    let vm = start(spec(socket.path(), 1));
    assert_eq!(ask(socket.path(), "true"), "\nexit 0\n");
    let mut gdb = GdbClient::attach(&vm);
    let error = GdbClient::try_attach(&vm).err();
    assert_eq!(error, Some(ErrorCode::DebuggerAttached));
    // A confined thread cannot create a pipe.
    let (_, output) = std::io::pipe().unwrap();
    vm.call(move |vm| {
        let error = vm.act(Action::Resume).unwrap_err();
        assert_eq!(error.code(), ErrorCode::DebuggerAttached);
        let target = DumpTarget::Stream {
            output: std::os::fd::OwnedFd::from(output).into(),
            preamble: Vec::new(),
        };
        let error = vm.save(target).unwrap_err();
        assert_eq!(error.code(), ErrorCode::DebuggerAttached);
    });
    // A pause by another client is a stop for the debugger.
    gdb.send("vCont;c");
    assert_eq!(ask(socket.path(), "true"), "\nexit 0\n");
    vm.call(|vm| vm.act(Action::Pause).unwrap());
    assert!(gdb.wait_for_stop().starts_with("T02"));
    gdb.expect_ok("D");
    gdb.expect_end(None);
    vm.call(|vm| {
        assert_eq!(vm.state(), VmState::Paused);
        vm.act(Action::Resume).unwrap();
    });
    assert_eq!(ask(socket.path(), "true"), "\nexit 0\n");

    let mut gdb = GdbClient::attach(&vm);
    gdb.send("vCont;c");
    assert_eq!(ask(socket.path(), "true"), "\nexit 0\n");
    vm.call(Vm::kill);
    gdb.expect_end(Some("X09"));
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_receives_its_own_breakpoint_exceptions() {
    let socket = ScratchFile::new("debugger-own-exceptions");
    let vm = start(spec(socket.path(), 1));
    // An ELF file with one segment, whose only code is a breakpoint.
    let machine = if cfg!(target_arch = "x86_64") {
        r"\076"
    } else {
        r"\267"
    };
    let word = |value: u64| {
        let bytes = value.to_le_bytes();
        bytes.map(|byte| format!("\\{byte:03o}")).concat()
    };
    let header = [
        r"\177ELF\002\001\001\000\000\000\000\000\000\000\000\000\002\000",
        machine,
        r"\000\001\000\000\000",
        &word(0x40_0078),
        &word(64),
        &word(0),
        r"\000\000\000\000\100\000\070\000\001\000\000\000\000\000\000\000",
        r"\001\000\000\000\005\000\000\000",
        &word(0),
        &word(0x40_0000),
        &word(0x40_0000),
        &word(0x7c),
        &word(0x7c),
        &word(0x1000),
    ];
    let program = [&header.concat(), BREAKPOINT, BREAKPOINT].concat();
    let command = format!(
        "busybox printf '{program}' >/tmp/trap; busybox chmod +x /tmp/trap; /tmp/trap; echo $?"
    );
    // The signal SIGTRAP ends the program.
    let expected = ask(socket.path(), &command);
    assert!(expected.contains("133\n"), "{expected}");
    let mut gdb = GdbClient::attach(&vm);
    gdb.send("vCont;c");
    assert_eq!(ask(socket.path(), &command), expected);
    gdb.interrupt();
    assert!(gdb.wait_for_stop().starts_with("T02"));

    // A pause has an effect even if the guest reaches one of its breakpoints at the same moment.
    gdb.send("vCont;c");
    let repeat = "(while true; do /tmp/trap; done) </dev/null >/dev/null 2>&1 &";
    ask(socket.path(), repeat);
    for _ in 0..200 {
        gdb.interrupt();
        assert!(gdb.wait_for_stop().starts_with("T02"));
        gdb.send("vCont;c");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_boot_is_debugged_from_its_first_instruction() {
    let socket = ScratchFile::new("debugger-boot");
    let vm = start(spec(socket.path(), 2));
    let function = address_of(socket.path(), "start_kernel");
    drop(vm);

    let mut vm = Vm::new(spec(socket.path(), 2), None).unwrap();
    // A confined thread cannot start other threads.
    vm.prepare_to_run().unwrap();
    let vm = confine(vm);
    let mut gdb = GdbClient::attach(&vm);
    assert_eq!(vm.call(|vm| vm.state()), VmState::Created);
    let entry = gdb.program_counter();
    assert_ne!(entry, 0);
    // The kernel has not enabled paging yet, so its functions have no memory.
    gdb.expect_ok(&format!("Z0,{function:x},{INSTRUCTION}"));
    let report = gdb.go_on();
    assert!(report.contains("swbreak:;"), "{report}");
    assert_eq!(gdb.program_counter(), function);
    let code = gdb.memory(function);

    gdb.expect_ok(&format!("z0,{function:x},{INSTRUCTION}"));
    gdb.send("vCont;c");
    ask(socket.path(), "busybox reboot -f &");
    let report = gdb.wait_for_stop();
    assert!(report.starts_with("T05"), "{report}");
    assert_eq!(gdb.program_counter(), entry);
    assert_eq!(vm.call(|vm| vm.reboot_count()), 1);
    gdb.expect_ok(&format!("Z0,{function:x},{INSTRUCTION}"));
    let report = gdb.go_on();
    assert!(report.contains("swbreak:;"), "{report}");
    assert_eq!(gdb.memory(function), code);
    gdb.expect_ok("D");
    gdb.expect_end(None);
    assert_eq!(ask(socket.path(), "true"), "\nexit 0\n");
}

#[test]
#[ignore = "needs a lab host"]
fn a_debugger_receives_a_panic_after_its_dump() {
    let files = ["debugger-panic", "debugger-panic-dump"];
    let [output, dump] = files.map(ScratchFile::new);
    fs::write(dump.path(), "").unwrap();
    let mut spec = spec_with_panic(output.path(), -1);
    spec.lifecycle.panic_dump = Some(dump.path().to_owned());
    spec.lifecycle.on_panic = OnPanic::Continue;
    let mut vm = Vm::new(spec, None).unwrap();
    vm.prepare_to_run().unwrap();
    let vm = confine(vm);
    let mut gdb = GdbClient::attach(&vm);
    let report = gdb.go_on();
    assert!(report.starts_with("T06"), "{report}");
    // The next reply follows after the dump is complete.
    let counter = gdb.program_counter();
    assert_eq!(vm.call(|vm| vm.state()), VmState::Paused);
    let core = CoreFile(fs::read(dump.path()).unwrap());
    let (kernel, counters) = core.notes();
    assert!(kernel.is_some());
    assert_eq!(counters, [usize::try_from(counter).unwrap()]);
    gdb.send("vCont;c");
    gdb.expect_end(Some("X06"));
    let reason = vm.call(|vm| vm.stop_cause().map(|stop| stop.reason));
    assert_eq!(reason, Some(StopReason::Crashed));
}
