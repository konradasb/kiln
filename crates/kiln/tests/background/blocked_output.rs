//! Tests of commands whose output nobody reads, such as on a terminal that no longer responds.

use std::io;
use std::process::Child;
use std::thread;
use std::time::Duration;

use kiln_lab_files::{end_of, wait_until};
use rustix::io::ioctl_fionread;

use crate::interruptions::send;
use crate::user::{AGENT, User};

/// Runs a command that prints more than a pipe accepts. Returns its exit code after SIGTERM.
fn terminate_blocked(user: &User, arguments: &[&str]) -> Option<i32> {
    let (unread, output) = io::pipe().unwrap();
    let mut command = user.command(arguments);
    // As on a terminal, the messages of the command have the same destination as its output.
    command.stdout(output.try_clone().unwrap()).stderr(output);
    let mut running = command.spawn().unwrap();
    let is_blocked = || {
        let before = ioctl_fionread(&unread).unwrap();
        thread::sleep(Duration::from_millis(300));
        before > 0 && ioctl_fionread(&unread).unwrap() == before
    };
    wait_until("the pipe is full", is_blocked);
    assert!(is_running(&mut running));
    send("-TERM", &running);
    wait_until("the end of the command", || !is_running(&mut running));
    end_of(&mut running).unwrap().code()
}

/// Returns whether a command is still running.
fn is_running(command: &mut Child) -> bool {
    command.try_wait().unwrap().is_none()
}

#[test]
#[ignore = "needs a lab host"]
fn a_signal_ends_a_command_that_cannot_print() {
    let user = User::new();
    let script = format!("while true; do busybox seq 1000; done & {AGENT}");
    let how = [
        "run",
        "--detach",
        "--vsock=cid=3",
        "--set=serial.keep=64KiB",
    ];
    user.run_script(&how, "web", &script);
    assert_eq!(terminate_blocked(&user, &["console", "web"]), Some(0));
    let exec = ["exec", "web", "--", "busybox", "seq", "1000000"];
    assert_eq!(terminate_blocked(&user, &exec), Some(125));
    assert_eq!(user.inspect("web")["state"], "running");
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}
