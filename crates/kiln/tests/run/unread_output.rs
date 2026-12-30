//! Tests of guests whose output nobody reads, or reads too late.

use std::io::{BufRead, BufReader, PipeReader, Read, pipe};
use std::process::{Child, Stdio};
use std::time::Duration;
use std::{mem, thread};

use kiln_lab_files::{LimitedReader, end_of, is_met_within, wait_until};
use rustix::io::ioctl_fionread;
use rustix::process::{Pid, Signal, kill_process};

use crate::kiln_run_with_root;

/// Returns whether a process ends within a time limit.
fn ends_within(kiln: &mut Child, limit: Duration) -> bool {
    is_met_within(limit, || kiln.try_wait().unwrap().is_some())
}

/// Starts a guest that prints more than a pipe holds, and then powers off. Returns the process and
/// its output after the guest has stopped. Nobody has read any output until then.
fn stopped_guest_with_unread_output() -> (Child, PipeReader) {
    let mut command = kiln_run_with_root();
    command.args([
        "--extra-arguments",
        "init=/bin/sh -- -c \"busybox seq 100000; busybox stty sane; busybox reboot -f\"",
    ]);
    let (output, unread) = pipe().unwrap();
    command.stdin(Stdio::null()).stdout(unread);
    let mut kiln = command.stderr(Stdio::piped()).spawn().unwrap();
    // The process has the last copies of the pipe.
    drop(command);
    let mut messages = BufReader::new(LimitedReader::new(kiln.stderr.take().unwrap())).lines();
    let warning = messages.next().unwrap().unwrap();
    assert!(warning.contains("not written in time"), "{warning}");
    // The warning precedes the end of the VM.
    assert!(!ends_within(&mut kiln, Duration::from_secs(1)));
    (kiln, output)
}

#[test]
#[ignore = "needs a lab host"]
fn a_slow_reader_receives_all_output_of_a_stopped_guest() {
    let (mut kiln, output) = stopped_guest_with_unread_output();
    let mut seen = String::new();
    LimitedReader::new(output)
        .read_to_string(&mut seen)
        .unwrap();
    assert!(end_of(&mut kiln).unwrap().success());
    assert!(seen.contains("\n99999\r\n100000\r\n"), "{seen}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_signal_ends_the_wait_for_a_slow_reader() {
    let (mut kiln, _output) = stopped_guest_with_unread_output();
    kill_process(Pid::from_child(&kiln), Signal::TERM).unwrap();
    let has_ended = ends_within(&mut kiln, Duration::from_secs(5));
    let _ = kiln.kill();
    assert!(has_ended && end_of(&mut kiln).unwrap().success());
}

#[test]
#[ignore = "needs a lab host"]
fn a_signal_ends_a_vm_whose_output_and_messages_are_not_read() {
    let mut command = kiln_run_with_root();
    command.args([
        "--set=lifecycle.shutdown_timeout_ms=300",
        "--extra-arguments",
        "init=/bin/sh -- -c \"while true; do busybox seq 1000; done\"",
    ]);
    let (unread, output) = pipe().unwrap();
    // This is `kiln run … 2>&1 | less`.
    command.stdout(output.try_clone().unwrap()).stderr(output);
    let mut kiln = command.stdin(Stdio::null()).spawn().unwrap();
    drop(command);
    let mut before = 0;
    wait_until("the pipe is full", || {
        thread::sleep(Duration::from_millis(500));
        let size = ioctl_fionread(&unread).unwrap();
        size > 0 && size == mem::replace(&mut before, size)
    });
    kill_process(Pid::from_child(&kiln), Signal::TERM).unwrap();
    let has_ended = ends_within(&mut kiln, Duration::from_secs(10));
    let _ = kiln.kill();
    assert!(has_ended && end_of(&mut kiln).unwrap().success());
}
