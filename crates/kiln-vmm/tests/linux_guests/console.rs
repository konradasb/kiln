//! The serial port and the reset of the machine.

use crate::machine::{Answer, run, run_script_and_answer, spec, spec_with_root};

#[test]
#[ignore = "needs a lab host"]
fn linux_prints_to_the_serial_port_and_resets_the_machine() {
    let output = run(spec(), "");
    let address = match std::env::consts::ARCH {
        "aarch64" => "ttyS0 at MMIO 0x9000000",
        _ => "ttyS0 at I/O 0x3f8",
    };
    for expected in [address, "is a 16550A", "Unable to mount root fs"] {
        assert!(output.contains(expected), "no {expected:?} in:\n{output}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn linux_receives_console_input() {
    let answer = Answer {
        // The kernel also prints its command line, in which `echo` is before this text.
        prompt: "\nWHO IS THERE",
        // This input exceeds the FIFO of the serial port.
        text: "someone with a rather long name, and a second one\n",
    };
    let script = "echo WHO IS THERE; read name; echo HELLO $name";
    let output = run_script_and_answer(spec_with_root(), script, Some(answer));
    let expected = "HELLO someone with a rather long name, and a second one";
    assert!(output.contains(expected), "no {expected:?} in:\n{output}");
}
