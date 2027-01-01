//! Integration tests of background VMs with Linux guests.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use std::{fs, thread};

use kiln_lab_files::{LimitedReader, end_of, lab_kernel, lab_root_disk, output_of, wait_until};

use serde_json::Value;

mod added_pmem;
mod added_shares;
mod added_vhost_user;
mod agent;
mod attached_programs;
mod balloon;
mod blocked_output;
mod container_images;
mod container_programs;
mod container_vms;
mod cpu_profiles;
mod debugging;
mod devices;
mod disk_server;
mod ending_guests;
mod exhausted_host;
mod forks;
mod forward;
mod guest_clock;
mod host_restarts;
mod images;
mod interruptions;
mod killed_commands;
mod many_clients;
mod memory_server;
mod metrics;
mod migration;
mod narrow_filters;
mod networks;
mod panics;
mod passed_files;
mod progress_line;
mod resize;
mod shares;
mod simultaneous_commands;
mod snapshots;
mod tracing;
mod upgrades;
mod user;
mod vhost_net;

use crate::user::{COUNT, User};

/// A guest script that shuts down when the power button is pressed.
const OBEY: &str = "exec 3</dev/input/event0; echo READY; \
    busybox head -c 1 <&3 >/dev/null; busybox poweroff -f";

/// Kills the process of a VM, like the OOM killer of the host.
fn kill(process: &Value) {
    let mut command = Command::new("kill");
    let command = command.arg("-9").arg(process.to_string());
    assert!(command.status().unwrap().success());
}

#[test]
#[ignore = "needs a lab host"]
fn a_background_vm_runs_and_restarts() {
    let user = User::new();
    assert_eq!(user.run_script(&["create"], "web", COUNT), "web\n");
    assert_eq!(user.list(), [("web".into(), "created".into())]);
    user.kiln(&["start", "web"]);
    user.wait_for_output("web", "COUNT 3\r\n");
    let table = user.kiln(&["ps"]);
    let mut lines = table
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>());
    let titles = lines.next().unwrap();
    assert_eq!(titles, ["NAME", "STATE", "VCPUS", "MEMORY", "PROCESS"]);
    let process = user.inspect("web")["process"]["id"].to_string();
    assert_eq!(
        lines.next().unwrap(),
        ["web", "running", "1", "128MiB", &process]
    );

    user.kiln(&["pause", "w"]);
    assert_eq!(user.inspect("web")["state"], "paused");
    user.expect_failure(&["start", "web"], 5, "kiln resume web");
    let before = user.kiln(&["logs", "web"]);
    thread::sleep(Duration::from_millis(100));
    assert_eq!(user.kiln(&["logs", "web"]), before);
    user.kiln(&["resume", "web"]);
    wait_until("more output", || user.kiln(&["logs", "web"]) != before);

    user.expect_failure(&["rm", "web"], 5, "kiln stop web");
    user.kiln(&["stop", "--force", "web"]);
    assert_eq!(user.inspect("web")["stop"]["reason"], "killed");
    user.expect_failure(&["pause", "web"], 5, "KILN-E0301");
    // The VM starts again with the same spec in a new process.
    let spec = user.inspect("web")["spec"].take();
    user.kiln(&["start", "web"]);
    let vm = user.inspect("web");
    assert_eq!((&vm["state"], &vm["spec"]), (&"running".into(), &spec));
    assert_ne!(vm["process"]["id"].to_string(), process);
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn kiln_stop_shuts_down_the_guest() {
    let user = User::new();
    user.run_script(&["create"], "new", COUNT);
    for (name, script) in [("obeys", OBEY), ("other", OBEY), ("stubborn", COUNT)] {
        user.run_script(&["run", "--detach"], name, script);
    }
    for name in ["obeys", "other"] {
        user.wait_for_output(name, "\nREADY");
    }
    user.wait_for_output("stubborn", "COUNT 3\r\n");
    let reason = |name| user.inspect(name)["stop"]["reason"].take();

    user.kiln(&["pause", "obeys"]);
    user.expect_failure(&["stop", "obeys"], 5, "kiln resume obeys");
    user.kiln(&["resume", "obeys"]);
    // A missing VM does not prevent the shutdown of the other VMs.
    let outcome = user.try_kiln(&["stop", "nobody", "new", "obeys"]);
    assert_eq!(outcome.code, Some(4), "{outcome:?}");
    assert!(
        outcome.error.starts_with("error: VM `nobody` "),
        "{outcome:?}"
    );
    user.kiln(&["stop", "obeys", "other"]);
    assert_eq!(reason("new"), "killed");
    assert_eq!(reason("obeys"), "powered-off");
    assert_eq!(reason("other"), "powered-off");
    user.kiln(&["stop", "obeys"]);

    let outcome = user.try_kiln(&["stop", "--timeout=1", "stubborn"]);
    assert_eq!(outcome.code, Some(0), "{outcome:?}");
    assert!(
        outcome
            .error
            .contains("`stubborn` did not shut down within 1 s"),
        "{outcome:?}"
    );
    assert_eq!(reason("stubborn"), "killed");
    user.kiln(&["start", "other"]);
    let outcome = user.try_kiln(&["rm", "new", "other", "obeys", "nobody", "stubborn"]);
    // The exit code is that of the first failure.
    assert_eq!(outcome.code, Some(5), "{outcome:?}");
    assert_eq!(outcome.error.matches("error: ").count(), 2, "{outcome:?}");
    assert_eq!(user.list(), [("other".to_owned(), "running".to_owned())]);
    user.kiln(&["rm", "--force", "other"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn events_report_the_vm_lifecycle() {
    let user = User::new();
    let script = "echo READY; busybox sleep 1; busybox reboot -f";
    user.run_script(&["create"], "web", script);
    let follower = user
        .command(&["events", "--output=json", "web"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    user.kiln(&["start", "web"]);
    user.kiln(&["pause", "web"]);
    user.kiln(&["resume", "web"]);
    // The event stream ends with the VM.
    let output = output_of(follower).unwrap();
    assert!(output.status.success());
    let output = String::from_utf8(output.stdout).unwrap();
    let events = output.lines().map(serde_json::from_str::<Value>);
    let events: Vec<_> = events.map(Result::unwrap).collect();
    let types: Vec<_> = events.iter().map(|event| &event["type"]).collect();
    assert_eq!(
        types,
        ["created", "started", "paused", "resumed", "stopped"]
    );
    assert_eq!(events[4]["stop"]["reason"], "rebooted");
    // The recorded events remain, and the events of the next process follow them.
    let again = user.kiln(&["events", "web"]);
    assert_eq!(again.lines().count(), 5);
    assert!(again.ends_with("Z  stopped (rebooted)\n"), "{again}");
    user.kiln(&["start", "web"]);
    let next = user.kiln(&["events", "--output=json", "web"]);
    let next: Value = serde_json::from_str(next.lines().next().unwrap()).unwrap();
    assert!(next["id"].as_u64() > events[4]["id"].as_u64());
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn the_console_log_has_a_size_limit() {
    let user = User::new();
    let script = "busybox seq 20000; echo LAST; busybox stty sane";
    let how = ["run", "--detach", "--set=serial.keep=64KiB"];
    assert_eq!(user.run_script(&how, "web", script), "web\n");
    let followed = user.try_kiln(&["logs", "--follow", "web"]);
    assert!(followed.output.contains("\n20000\r\nLAST\r\n"));
    let read = user.try_kiln(&["logs", "web"]);
    assert_eq!(read.code, Some(0));
    assert!(
        read.error.contains("bytes of old output were discarded"),
        "{}",
        read.error
    );
    assert!(read.output.contains("\n20000\r\nLAST\r\n"));
    assert!((64 << 10..=(80 << 10) + 8192).contains(&read.output.len()));
    assert!(!read.output.contains('\0'));
    let log = fs::metadata(user.directory.join("kiln/web/console.log")).unwrap();
    assert!(log.len() > 128 << 10, "{}", log.len());
    assert!(log.blocks() * 512 <= 92 << 10, "{}", log.blocks());
    user.kiln(&["rm", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn followed_logs_end_with_the_vm() {
    let user = User::new();
    let script = "busybox sleep 1; echo LAST; busybox stty sane; busybox reboot -f";
    assert_eq!(
        user.run_script(&["run", "--detach"], "web", script),
        "web\n"
    );
    let followed = user.kiln(&["logs", "--follow", "web"]);
    assert!(followed.contains("\nLAST\r\n"), "{followed}");
    assert_eq!(user.inspect("web")["stop"]["reason"], "rebooted");
    assert_eq!(user.kiln(&["logs", "--kiln", "web"]), "");
    assert!(user.kiln(&["ps"]).contains("stopped (rebooted)"));
    user.kiln(&["rm", "web"]);
    user.expect_no_vms();
}

/// The events of a killed process end without a stop.
#[test]
#[ignore = "needs a lab host"]
fn followed_logs_end_with_a_killed_process() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", COUNT);
    let mut command = user.command(&["logs", "--follow", "web"]);
    let mut followed = command.stdout(Stdio::piped()).spawn().unwrap();
    let mut output = BufReader::new(LimitedReader::new(followed.stdout.take().unwrap()));
    let mut line = Vec::new();
    while !line.starts_with(b"COUNT 3") {
        line.clear();
        assert_ne!(output.read_until(b'\n', &mut line).unwrap(), 0);
    }
    kill(&user.inspect("web")["process"]["id"]);
    let mut rest = Vec::new();
    output.read_to_end(&mut rest).unwrap();
    assert!(end_of(&mut followed).unwrap().success());
    // The complete output is printed.
    let printed = [line, rest].concat();
    assert!(user.kiln(&["logs", "web"]).as_bytes().ends_with(&printed));
    user.kiln(&["rm", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn followed_logs_end_with_their_reader() {
    let user = User::new();
    let script = "echo READY; busybox sleep 1000";
    user.run_script(&["run", "--detach"], "web", script);
    user.wait_for_output("web", "READY\r\n");
    let mut command = user.command(&["logs", "--follow", "web"]);
    let mut followed = command.stdout(Stdio::piped()).spawn().unwrap();
    let mut output = LimitedReader::new(followed.stdout.take().unwrap());
    output.read_exact(&mut [0]).unwrap();
    thread::sleep(Duration::from_millis(300));
    assert_eq!(followed.try_wait().unwrap(), None);
    // The guest prints nothing more.
    drop(output);
    wait_until("the end of the command", || {
        followed.try_wait().unwrap().is_some()
    });
    user.kiln(&["rm", "--force", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_with_a_killed_process_can_start_again() {
    let user = User::new();
    let vsock = ["run", "--detach", "--vsock=cid=3"];
    user.run_script(&vsock, "web", COUNT);
    let vm = user.inspect("web");
    let socket = user.directory.join("kiln/web/vsock.sock");
    assert_eq!(vm["spec"]["vsock"]["socket"], socket.to_str().unwrap());
    kill(&vm["process"]["id"]);
    let vm = user.wait_for_state("web", "stopped");
    assert_eq!(vm["stop"]["problem"]["code"], "KILN-E0306");
    user.kiln(&["stop", "web"]);
    user.expect_failure(&["resume", "web"], 5, "kiln start web");
    user.kiln(&["start", "web"]);
    kill(&user.inspect("web")["process"]["id"]);
    user.wait_for_state("web", "stopped");
    user.kiln(&["rm", "web"]);
    user.expect_no_vms();
}

#[test]
#[ignore = "needs a lab host"]
fn all_stopped_vms_can_be_removed_at_once() {
    let user = User::new();
    assert_eq!(user.kiln(&["rm", "--stopped"]), "");
    user.run_script(&["create"], "created", COUNT);
    for name in ["killed", "running", "stopped"] {
        user.run_script(&["run", "--detach"], name, COUNT);
    }
    kill(&user.inspect("killed")["process"]["id"]);
    user.wait_for_state("killed", "stopped");
    user.kiln(&["stop", "--force", "stopped"]);
    assert_eq!(user.kiln(&["rm", "--stopped"]), "killed\nstopped\n");
    let left = [("created", "created"), ("running", "running")];
    assert_eq!(
        user.list(),
        left.map(|(name, state)| (name.into(), state.into()))
    );
}

#[test]
#[ignore = "needs a lab host"]
fn a_failed_start_leaves_no_files() {
    let user = User::new();
    let kernel = lab_kernel();
    let kernel = kernel.to_str().unwrap();
    let disk = ["create", "--kernel", kernel, "--disk=/nowhere"];
    user.expect_failure(&disk, 1, "KILN-E0401");
    user.expect_failure(&["create", "--kernel=x", "--name=../web"], 2, "KILN-E0205");
    user.expect_no_vms();
    let name = user.kiln(&["create", "--kernel", kernel]);
    let name = name.trim();
    assert!(name.starts_with("vm-"), "{name}");
    user.expect_failure(
        &["create", "--kernel", kernel, "--name", name],
        5,
        "KILN-E0305",
    );
    user.expect_failure(&["start", "web"], 4, "KILN-E0302");
    user.kiln(&["rm", name]);
    user.expect_no_vms();
}

/// Starts a VM in the foreground.
fn run_attached(user: &User, script: &str) -> Child {
    let mut command = user.command(&["run", "--name=web", "--memory=128MiB"]);
    command.arg("--kernel").arg(lab_kernel());
    let disk = lab_root_disk();
    command.arg(format!("--disk=read_only=true,path={}", disk.display()));
    command.arg(format!("--extra-arguments=init=/bin/sh -- -c \"{script}\""));
    let kiln = command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let kiln = kiln.spawn().unwrap();
    wait_until("the VM", || {
        user.list() == [("web".into(), "running".into())]
    });
    kiln
}

#[test]
#[ignore = "needs a lab host"]
fn a_foreground_vm_accepts_other_commands() {
    let user = User::new();
    for end in [&["stop", "--force", "web"][..], &["rm", "--force", "web"]] {
        let kiln = run_attached(&user, COUNT);
        assert_eq!(user.inspect("web")["process"]["id"], kiln.id());
        user.kiln(&["pause", "web"]);
        user.kiln(&["resume", "web"]);
        user.expect_failure(&["logs", "web"], 1, "on the terminal of that command");
        user.kiln(end);
        let output = output_of(kiln).unwrap();
        assert!(output.status.success());
        assert_eq!(output.stderr, b"the VM was killed\n");
        user.expect_no_vms();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn kiln_stop_shuts_down_a_foreground_vm() {
    let user = User::new();
    let mut kiln = run_attached(&user, OBEY);
    let mut output = BufReader::new(LimitedReader::new(kiln.stdout.take().unwrap()));
    let mut line = Vec::new();
    while line != b"READY\r\n" {
        line.clear();
        assert_ne!(output.read_until(b'\n', &mut line).unwrap(), 0);
    }
    // The runtime files of the VM are removed before the command exits.
    user.kiln(&["stop", "web"]);
    let ended = output_of(kiln).unwrap();
    assert!(ended.status.success());
    assert_eq!(String::from_utf8(ended.stderr).unwrap(), "");
    user.expect_no_vms();
}

/// A guest script that answers each input line until the first empty line.
const ANSWER: &str = "busybox stty -echo; echo READY; while read line; do \
    test -z $line && busybox poweroff -f; echo GOT-$line; done";

#[test]
#[ignore = "needs a lab host"]
fn a_program_can_use_the_console() {
    let user = User::new();
    user.run_script(&["run", "--detach"], "web", ANSWER);
    // The kernel prints its command line, which contains the script, and discards input that
    // arrives before the console is open.
    user.wait_for_output("web", "\nREADY");
    let mut console = user.command(&["console", "web"]);
    let console = console.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut console = console.stderr(Stdio::piped()).spawn().unwrap();
    let mut input = console.stdin.take().unwrap();
    input.write_all(b"one\ntwo\n").unwrap();
    user.wait_for_output("web", "\nGOT-two");
    // The guest exits after the empty line, and the console closes.
    input.write_all(b"\n").unwrap();
    let output = output_of(console).unwrap();
    assert!(output.status.success());
    let printed = String::from_utf8(output.stdout).unwrap();
    assert!(printed.contains("GOT-one\r\nGOT-two\r\n"), "{printed}");
    assert_eq!(output.stderr, b"`web` has stopped\n");
    // The log also contains the console output.
    assert!(user.kiln(&["logs", "web"]).contains("GOT-one"));
    user.wait_for_state("web", "stopped");
    user.expect_failure(&["console", "web"], 5, "KILN-E0301");
    user.kiln(&["rm", "web"]);
    user.run_script(&["create", "--set=serial.output=none"], "web", ANSWER);
    user.expect_failure(&["console", "web"], 5, "KILN-E0308");
    user.kiln(&["rm", "web"]);
    user.expect_no_vms();
}
