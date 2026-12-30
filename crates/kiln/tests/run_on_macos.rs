//! Tests of `kiln run` with Linux guests on Hypervisor.framework.
//!
//! The tests need a Mac with macOS 26, and the guest of the lab:
//!
//! ```text
//! KILN_LAB_DIRECTORY=$PWD/.lab cargo test -p kiln --test run_on_macos -- --ignored
//! ```
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::ffi::{OsString, c_char, c_int};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use std::{fs, ptr, thread};

use kiln_lab_files::{lab_kernel, lab_root_disk};
use kiln_test_files::TestDirectory;
use serde_json::Value;

/// The maximum time to wait for a guest.
const DEADLINE: Duration = Duration::from_secs(60);

/// The interval at which a test looks for the end of a process.
const INTERVAL: Duration = Duration::from_millis(5);

/// The entitlements that a program needs to create VMs.
const ENTITLEMENTS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../lab/mac-hypervisor/entitlements.plist"
);

/// A directory with a signed program and the files of its VMs. The tests run one after the other,
/// so that only one guest uses memory at a time.
struct Host {
    directory: TestDirectory,
    _turn: MutexGuard<'static, ()>,
}

impl Host {
    fn new() -> Self {
        static TURN: Mutex<()> = Mutex::new(());
        let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        // The path of a socket has at most 104 bytes on macOS.
        let directory = TestDirectory::new("run");
        let program = directory.join("kiln");
        fs::copy(env!("CARGO_BIN_EXE_kiln"), &program).unwrap();
        let mut sign = Command::new("codesign");
        sign.args(["--sign", "-", "--force", "--entitlements", ENTITLEMENTS]);
        let signed = sign.arg(&program).output().unwrap();
        assert!(signed.status.success(), "{signed:?}");
        Self {
            directory,
            _turn: turn,
        }
    }

    fn kiln(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(self.directory.join("kiln"));
        command.args(arguments).current_dir(&*self.directory);
        command.env("XDG_RUNTIME_DIR", self.directory.join("run"));
        command.env("KILN_IMAGES", self.directory.join("images"));
        command.stdin(Stdio::null());
        command
    }

    /// Returns `kiln run` with the kernel and the root file system of the lab.
    fn run(&self, arguments: &[&str]) -> Command {
        let mut disk = OsString::from("temporary_overlay=.,path=");
        disk.push(lab_root_disk());
        let mut command = self.kiln(&["run", "--memory=256MiB"]);
        command.arg("--kernel").arg(lab_kernel());
        command.arg("--disk").arg(disk).args(arguments);
        command
    }

    /// Returns the output of a successful command.
    fn output_of(&self, arguments: &[&str]) -> String {
        let output = self.kiln(arguments).output().unwrap();
        assert!(output.status.success(), "{arguments:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // A failed test can leave a background VM.
        let _ = self.kiln(&["rm", "--force", "web"]).output();
    }
}

/// A VM in the foreground, whose console is a pair of pipes.
struct Foreground {
    process: Child,
    input: ChildStdin,
    lines: Receiver<String>,
}

impl Foreground {
    fn start(mut command: Command) -> Self {
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut process = command.stderr(Stdio::piped()).spawn().unwrap();
        let output = BufReader::new(process.stdout.take().unwrap());
        let (sender, lines) = channel();
        thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                println!("{line}");
                let _ = sender.send(line);
            }
        });
        Self {
            input: process.stdin.take().unwrap(),
            process,
            lines,
        }
    }

    /// Waits for a line with this text.
    fn wait_for(&self, text: &str) {
        let deadline = Instant::now() + DEADLINE;
        loop {
            let time_left = deadline.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(time_left);
            assert!(line.is_ok(), "no line has `{text}`");
            if line.is_ok_and(|line| line.contains(text)) {
                return;
            }
        }
    }

    fn enter(&mut self, line: &str) {
        writeln!(self.input, "{line}").unwrap();
    }

    /// Waits for the end, and returns the exit code and the messages.
    fn end(mut self) -> (Option<i32>, String) {
        let deadline = Instant::now() + DEADLINE;
        let status = loop {
            if let Some(status) = self.process.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "the process does not end");
            thread::sleep(INTERVAL);
        };
        let mut messages = String::new();
        let mut error = self.process.stderr.take().unwrap();
        error.read_to_string(&mut messages).unwrap();
        (status.code(), messages)
    }
}

impl Drop for Foreground {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// Returns the message of a refused command.
fn refusal(output: &Output) -> String {
    assert!(!output.status.success(), "{output:?}");
    String::from_utf8(output.stderr.clone()).unwrap()
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn linux_boots_to_a_shell_and_a_power_off() {
    let host = Host::new();
    let mut vm = Foreground::start(host.run(&["--cpus=2", "--extra-arguments=init=/bin/sh rw"]));
    vm.wait_for("Run /bin/sh as init process");
    vm.enter("echo processors: $(busybox nproc)");
    vm.wait_for("processors: 2");
    // The page cache is dropped, so the second command reads from the disk.
    vm.enter("echo stored > /file; busybox sync");
    vm.enter("busybox mount -t proc none /proc; echo 3 > /proc/sys/vm/drop_caches");
    vm.enter("echo the disk has $(busybox cat /file)");
    vm.wait_for("the disk has stored");
    vm.enter("busybox poweroff -f");
    let (code, messages) = vm.end();
    assert_eq!(code, Some(0), "{messages}");
    assert_eq!(messages, "");
    assert_eq!(remaining_files(&host.directory), ["kiln"]);
}

/// Returns the names of the files in a directory that contain something.
fn remaining_files(directory: &Path) -> Vec<String> {
    let files = fs::read_dir(directory).unwrap().map(Result::unwrap);
    let files = files.filter(|file| file.metadata().unwrap().is_file());
    files
        .map(|file| file.file_name().into_string().unwrap())
        .collect()
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_vm_runs_in_the_background() {
    let host = Host::new();
    let started = host.run(&["--detach", "--name=web"]).output().unwrap();
    assert!(started.status.success(), "{started:?}");
    let deadline = Instant::now() + DEADLINE;
    while !host
        .output_of(&["logs", "web"])
        .contains("KILN-GUEST-BOOTED")
    {
        assert!(Instant::now() < deadline, "the guest does not boot");
        thread::sleep(INTERVAL);
    }
    let state: Value = serde_json::from_str(&host.output_of(&["inspect", "web"])).unwrap();
    let process = state["process"]["id"].as_i64().unwrap();
    assert!(is_confined(process.try_into().unwrap()));
    host.output_of(&["pause", "web"]);
    assert!(host.output_of(&["ps"]).contains("paused"));
    host.output_of(&["resume", "web"]);
    assert!(host.output_of(&["ps"]).contains("running"));

    let mut save = host.kiln(&["snapshot", "create", "web", "snapshot"]);
    let message = refusal(&save.output().unwrap());
    assert!(message.contains("snapshots require Linux"), "{message}");
    let message = refusal(&host.kiln(&["dump", "web", "dump"]).output().unwrap());
    assert!(message.contains("crash dumps require Linux"), "{message}");

    host.output_of(&["rm", "--force", "web"]);
    assert_eq!(host.output_of(&["ps"]).lines().count(), 1);
}

/// Returns whether a process has a sandbox profile.
#[expect(unsafe_code, reason = "no safe library examines a sandbox")]
fn is_confined(process: i32) -> bool {
    unsafe extern "C" {
        /// Returns whether the kernel would deny an operation of a process. Without an operation,
        /// this is so for each process with a profile.
        fn sandbox_check(process: i32, operation: *const c_char, filter: c_int, ...) -> c_int;
    }
    // SAFETY: a null pointer means no operation, which has no further arguments.
    unsafe { sandbox_check(process, ptr::null(), 0) != 0 }
}

/// Returns whether the process of a VM listens on a socket.
fn is_served(socket: &Path) -> bool {
    UnixStream::connect(socket).is_ok()
}

/// Waits until the process of a VM listens on its socket, or has ended.
fn wait_until_served(socket: &Path, expected: bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while is_served(socket) != expected {
        assert!(Instant::now() < deadline, "not {expected} in time");
        thread::sleep(INTERVAL);
    }
}

#[test]
fn a_process_ends_with_the_command_that_has_started_it() {
    for variable in ["KILN_CREATOR", "KILN_PARENT"] {
        let directory = TestDirectory::new("parent");
        let socket = directory.join("socket");
        let script = format!("{variable}=$$ \"$0\" serve --socket \"$1\" & wait");
        let mut parent = Command::new("sh");
        parent.args(["-c", &script, env!("CARGO_BIN_EXE_kiln")]);
        let parent = parent.arg(&socket).stdin(Stdio::null());
        let mut parent = parent.stderr(Stdio::null()).spawn().unwrap();
        wait_until_served(&socket, true);
        parent.kill().unwrap();
        parent.wait().unwrap();
        wait_until_served(&socket, false);
    }
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_missing_feature_is_named() {
    let host = Host::new();
    let spec = host.directory.join("forkable.toml");
    fs::write(spec, "[lifecycle]\nforkable = true\n").unwrap();
    for (arguments, feature) in [
        (&["--net"][..], "network cards"),
        (&["--share=."], "shared directories"),
        (&["--disk=path=x,direct_io=true"], "disks with direct I/O"),
        (&["-f", "forkable.toml"], "forks"),
        (&["alpine"], "container images"),
        (&["--detach", "--name=web", "alpine"], "container images"),
        (&["--detach", "--name=web", "--net"], "network cards"),
    ] {
        let message = refusal(&host.run(arguments).output().unwrap());
        let expected = format!("{feature} require Linux");
        assert!(message.contains(&expected), "{arguments:?}: {message}");
    }
    assert_eq!(host.output_of(&["ps"]).lines().count(), 1);
}
