//! Tests of the commands for the VM at the path of an API socket.

use std::fs;
use std::os::unix::fs::{chown, lchown, symlink};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, Output};

use kiln_lab_files::{kiln_program, run_program};

use super::{GROUP, Jailed, Root, USER, ask, request};

/// Runs a command with the path of a socket as the last argument.
fn run(arguments: &[&str], socket: &Path) -> Output {
    let mut command = Command::new(kiln_program());
    command.args(arguments).arg(socket);
    run_program(&mut command).unwrap()
}

/// Returns the standard output of a successful command.
fn output_of(arguments: &[&str], socket: &Path) -> String {
    let output = run(arguments, socket);
    assert!(output.status.success(), "{arguments:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// Checks that a command does not connect to a socket.
fn assert_refused(arguments: &[&str], socket: &Path, reason: &str) {
    let output = run(arguments, socket);
    assert!(!output.status.success(), "{arguments:?}: {output:?}");
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains(reason), "{arguments:?}: {message}");
}

#[test]
#[ignore = "needs a lab host"]
fn commands_control_a_jailed_vm_by_its_socket() {
    let root = Root::new();
    let jailed = Jailed::start(&root, &mut root.jail());
    let body = request("busybox sleep 60").to_string();
    let vm = ask(&root.api(), "POST", "/v1/vms", &body);
    assert_eq!(vm["state"], "running", "{vm}");

    output_of(&["pause"], &root.api());
    assert!(output_of(&["inspect"], &root.api()).contains("\"paused\""));
    output_of(&["resume"], &root.api());
    output_of(&["stop", "--force"], &root.api());
    assert!(output_of(&["events"], &root.api()).contains("stopped"));
    output_of(&["rm"], &root.api());

    jailed.end();
    assert_refused(&["inspect"], &root.api(), "KILN-E0306");
}

#[test]
#[ignore = "needs a lab host"]
fn commands_connect_only_to_a_process_of_the_user_of_the_socket() {
    let root = Root::new();
    let directory = root.0.join("run");
    fs::create_dir(&directory).unwrap();
    chown(&directory, Some(USER), Some(GROUP)).unwrap();

    // The process of this test belongs to root.
    let socket = directory.join("socket");
    let _listener = UnixListener::bind(&socket).unwrap();
    chown(&socket, Some(USER), Some(GROUP)).unwrap();

    let link = directory.join("link");
    symlink("socket", &link).unwrap();
    lchown(&link, Some(USER), Some(GROUP)).unwrap();
    for arguments in [&["inspect"][..], &["relay", "--socket"]] {
        assert_refused(arguments, &socket, "the user of the process is 0");
        assert_refused(arguments, &link, "symbolic link");
    }
}
