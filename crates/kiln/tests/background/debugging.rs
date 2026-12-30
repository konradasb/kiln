//! Tests of `kiln debug`, which GDB starts for its connection.

use std::io::{Read, Write};
use std::process::{ChildStdin, ChildStdout, Stdio};

use kiln_lab_files::{LimitedReader, end_of, wait_until};

use crate::panics::events;
use crate::user::{COUNT, User};

/// Sends a command of the remote protocol.
fn send(debugger: &mut ChildStdin, body: &str) {
    let sum = body.bytes().fold(0_u8, u8::wrapping_add);
    write!(debugger, "${body}#{sum:02x}").unwrap();
}

/// Receives a packet, after an acknowledgement if one is due.
fn receive(debugger: &mut LimitedReader<ChildStdout>) -> String {
    let mut packet = String::new();
    let mut byte = [0];
    while !packet.ends_with('#') {
        debugger.read_exact(&mut byte).unwrap();
        packet.push(byte[0].into());
    }
    debugger.read_exact(&mut [0; 2]).unwrap();
    let body = packet.trim_start_matches('+').strip_prefix('$').unwrap();
    body.trim_end_matches('#').to_owned()
}

/// Returns the last number that the guest has printed completely.
fn count(user: &User) -> u64 {
    let output = user.kiln(&["logs", "web"]);
    let lines = output.split_inclusive('\n');
    let mut numbers = lines.filter_map(|line| line.strip_prefix("COUNT ")?.strip_suffix("\r\n"));
    numbers.next_back().unwrap().parse().unwrap()
}

#[test]
#[ignore = "needs a lab host"]
fn a_debugger_attaches_through_the_command() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    user.wait_for_output("web", "COUNT 3\r\n");
    let mut command = user.command(&["debug", "web"]);
    let command = command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut debugger = command.spawn().unwrap();
    let mut input = debugger.stdin.take().unwrap();
    let mut output = LimitedReader::new(debugger.stdout.take().unwrap());
    send(&mut input, "?");
    let report = receive(&mut output);
    assert!(report.starts_with("T05thread:1;"), "{report}");
    assert_eq!(user.inspect("web")["state"], "paused");
    for refused in [&["debug", "web"][..], &["resume", "web"]] {
        let outcome = user.try_kiln(refused);
        assert_ne!(outcome.code, Some(0));
        assert!(outcome.error.contains("KILN-E0315"), "{outcome:?}");
    }

    send(&mut input, "vCont;c");
    let before = count(&user);
    wait_until("the guest continues", || count(&user) > before);
    input.write_all(&[3]).unwrap();
    let report = receive(&mut output);
    assert!(report.starts_with("T02"), "{report}");
    assert_eq!(user.inspect("web")["state"], "paused");

    // The guest continues without its debugger.
    drop(input);
    assert!(end_of(&mut debugger).unwrap().success());
    let before = count(&user);
    wait_until("the guest continues", || count(&user) > before);
    // The list of events is complete when the VM has stopped.
    user.kiln(&["stop", "--force", "web"]);
    let expected = ["created", "started", "paused", "resumed", "stopped"];
    assert_eq!(events(&user), expected);
    user.kiln(&["rm", "web"]);
}
