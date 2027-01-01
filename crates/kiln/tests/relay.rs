//! Tests of `kiln relay` with a simulated process of a VM.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::env;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use kiln_lab_files::{RunningProgram, end_of, kiln_program};
use kiln_test_files::TestDirectory;

/// The request that is sent.
const REQUEST: &[u8] = b"POST /v1/vms/web/migrations HTTP/1.1\r\n\r\n";

/// The number of SIGTERM.
const SIGTERM: i32 = 15;

/// Returns the path of `kiln`. A lab host does not have the directory of the build. The tests need
/// no guest, so they also run without a lab host, in `cargo xtask check`.
fn program() -> PathBuf {
    if cfg!(target_os = "linux") && env::var_os("KILN_LAB_DIRECTORY").is_some() {
        kiln_program()
    } else {
        env!("CARGO_BIN_EXE_kiln").into()
    }
}

/// Starts a relay, and returns it with the connection to the VM, which has received the request.
/// The input of the relay has ended.
fn relayed_request() -> (RunningProgram, UnixStream) {
    let directory = TestDirectory::new("relay");
    let socket = directory.join("api");
    let listener = UnixListener::bind(&socket).unwrap();
    let mut command = Command::new(program());
    command.arg("relay").arg("--socket").arg(&socket);
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut relay = RunningProgram::start(&mut command).unwrap();
    relay.stdin.take().unwrap().write_all(REQUEST).unwrap();
    let (mut connection, _) = listener.accept().unwrap();
    let mut received = [0; REQUEST.len()];
    connection.read_exact(&mut received).unwrap();
    assert_eq!(received, REQUEST);
    // The end of the input does not cancel the request.
    let timeout = |timeout| connection.set_read_timeout(Some(timeout)).unwrap();
    timeout(Duration::from_millis(100));
    let error = (&connection).read(&mut received).unwrap_err();
    assert!(matches!(
        error.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut
    ));
    timeout(Duration::from_secs(60));
    (relay, connection)
}

#[test]
fn a_relay_reports_that_it_is_ready_before_it_reads_the_request() {
    let directory = TestDirectory::new("ready-relay");
    let (socket, passed) = (directory.join("api"), directory.join("child"));
    let listener = UnixListener::bind(&socket).unwrap();
    let mut command = Command::new(program());
    command.arg("relay").arg("--socket").arg(&socket);
    command.arg("--report-ready");
    command
        .arg("--pass")
        .arg(format!("listen={}", passed.display()));
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut relay = RunningProgram::start(&mut command).unwrap();
    let mut line = [0; 3];
    relay
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut line)
        .unwrap();
    assert_eq!(&line, b"[]\n");
    // The files are open and the VM has accepted the connection, but it has received nothing.
    UnixStream::connect(&passed).unwrap();
    let (mut connection, _) = listener.accept().unwrap();
    relay.kill().unwrap();
    assert_eq!(connection.read(&mut [0]).unwrap(), 0);
}

/// Sends SIGTERM to a relay.
fn terminate(relay: &RunningProgram) {
    let mut kill = Command::new("kill");
    kill.args(["-TERM", &relay.id().to_string()]);
    assert!(kill.status().unwrap().success());
}

#[test]
fn a_signal_cancels_the_request_and_keeps_the_response() {
    let (mut relay, mut connection) = relayed_request();
    terminate(&relay);
    assert_eq!(connection.read(&mut [0]).unwrap(), 0);
    connection.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
    drop(connection);
    let mut response = String::new();
    let mut output = relay.stdout.take().unwrap();
    output.read_to_string(&mut response).unwrap();
    assert_eq!(response, "HTTP/1.1 200 OK\r\n\r\n");
    assert!(end_of(&mut relay).unwrap().success());
}

#[test]
fn a_second_signal_ends_the_relay() {
    let (mut relay, mut connection) = relayed_request();
    terminate(&relay);
    assert_eq!(connection.read(&mut [0]).unwrap(), 0);
    terminate(&relay);
    assert_eq!(end_of(&mut relay).unwrap().signal(), Some(SIGTERM));
}
