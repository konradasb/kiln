//! A Linux machine for the tests.

use std::fs::File;
use std::io::{Read, Write, pipe};
use std::os::fd::OwnedFd;
use std::thread;
use std::time::Duration;

use kiln_lab_files::{lab_kernel, lab_root_disk};

use kiln_spec::{DiskSpec, VmSpec};
use kiln_units::ByteSize;
use kiln_vmm::{ConsoleFiles, ConsoleOutput, MachineEvent, PausedMachine};

use crate::log_output::show_warnings;

/// The time limit for a guest. A boot takes less than a second without large transfers.
const DEADLINE: Duration = Duration::from_secs(60);

/// Returns a machine with 256 MiB of memory, and without optional devices.
pub(crate) fn spec() -> VmSpec {
    show_warnings();
    let mut spec = VmSpec::default();
    spec.boot.kernel = Some(lab_kernel());
    spec.memory.size = ByteSize::from_mib(256);
    spec
}

/// Returns such a machine with the root file system of the lab as its first disk.
pub(crate) fn spec_with_root() -> VmSpec {
    let path = lab_root_disk();
    let mut spec = spec();
    spec.disks.push(DiskSpec {
        read_only: true,
        ..DiskSpec::new(path)
    });
    spec
}

/// Boots Linux from the root disk with a shell script as the init. Returns the console output.
pub(crate) fn run_script(spec: VmSpec, script: &str) -> String {
    run_script_and_answer(spec, script, None)
}

/// Like [`run_script`], with console input.
pub(crate) fn run_script_and_answer(spec: VmSpec, script: &str, answer: Option<Answer>) -> String {
    // Linux panics when the script exits, and drops output that its driver has not sent yet. `stty`
    // waits for the output.
    let script = format!("{script}; busybox stty sane");
    let init = "root=/dev/vda ro init=/bin/sh --";
    run_and_answer(spec, &format!("{init} -c \"{script}\""), answer)
}

/// Boots Linux until it resets the machine. Returns the console output. Linux also resets the
/// machine after a panic, for example without a root file system or after the exit of its init.
pub(crate) fn run(spec: VmSpec, arguments: &str) -> String {
    run_and_answer(spec, arguments, None)
}

/// Console input that is sent after this output.
pub(crate) struct Answer {
    pub(crate) prompt: &'static str,
    pub(crate) text: &'static str,
}

/// Like [`run`], with console input.
fn run_and_answer(mut spec: VmSpec, arguments: &str, answer: Option<Answer>) -> String {
    spec.boot.arguments = Some(format!("console=ttyS0 reboot=k panic=-1 {arguments}"));
    run_spec(spec, answer)
}

/// Boots Linux with the arguments of the spec until it resets the machine. Returns the console
/// output.
pub(crate) fn run_spec(mut spec: VmSpec, answer: Option<Answer>) -> String {
    spec.name_devices();
    let (mut printed, output) = pipe().unwrap();
    let (input, mut keyboard) = pipe().unwrap();
    let console = ConsoleFiles {
        input: Some(File::from(OwnedFd::from(input))),
        output: ConsoleOutput::file(File::from(OwnedFd::from(output)), None).unwrap(),
        end_key: None,
        written: None,
    };
    let reading = thread::spawn(move || {
        let mut answer = answer;
        let mut output = String::new();
        let mut bytes = [0; 4096];
        loop {
            let count = printed.read(&mut bytes).unwrap();
            if count == 0 {
                return output;
            }
            output.push_str(&String::from_utf8_lossy(&bytes[..count]));
            if let Some(answer) = answer.take_if(|answer| output.contains(answer.prompt)) {
                keyboard.write_all(answer.text.as_bytes()).unwrap();
            }
        }
    });
    let machine = PausedMachine::new(spec, Some(console)).unwrap();
    let running = machine.resume().unwrap();
    let mut event = running.events().wait(DEADLINE);
    if matches!(event, Some(MachineEvent::GuestPanicked)) {
        // The reset follows.
        event = running.events().wait(DEADLINE);
    }
    // The drop closes the console, which ends the output.
    drop(running);
    let output = reading.join().unwrap();
    println!("{output}");
    assert!(
        matches!(event, Some(MachineEvent::Reset)),
        "{event:?} in place of a reset:\n{output}"
    );
    output
}
