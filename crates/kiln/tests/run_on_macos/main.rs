//! Tests of `kiln run` with Linux guests on Hypervisor.framework.
//!
//! The tests need a Mac with macOS 26, and the guest of the lab:
//!
//! ```text
//! KILN_LAB_DIRECTORY=$PWD/.lab cargo test -p kiln --test run_on_macos -- --ignored
//! ```
//!
//! The tests of networks also need `gvproxy` in `PATH`, and are skipped without it.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod forks;
mod images;
mod incremental_snapshots;
mod migration;
mod networks;
mod resources;
mod shares;
mod snapshots;
mod traces;

use std::ffi::{OsString, c_char, c_int};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use std::{fs, ptr, thread};

use kiln_lab_files::{
    LimitedReader, RunningProgram, end_of, lab_kernel, lab_root_disk, run_program, wait_until,
};
use kiln_test_files::TestDirectory;
use serde_json::Value;

/// The maximum time to wait for a guest.
const DEADLINE: Duration = Duration::from_secs(60);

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
        let signed = run_program(sign.arg(&program)).unwrap();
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
        let output = run_program(&mut self.kiln(arguments)).unwrap();
        assert!(output.status.success(), "{arguments:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // A test can leave background VMs, and any of them can be missing.
        for name in ["web", "one", "two", "three"] {
            let _ = run_program(&mut self.kiln(&["rm", "--force", name]));
        }
    }
}

/// A VM in the foreground, whose console is a pair of pipes.
struct Foreground {
    process: RunningProgram,
    input: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl Foreground {
    fn start(command: Command) -> Self {
        Self::start_with(command, Stdio::piped())
    }

    fn start_with(mut command: Command, input: Stdio) -> Self {
        command.stdin(input).stdout(Stdio::piped());
        let mut process = RunningProgram::start(command.stderr(Stdio::piped())).unwrap();
        let output = BufReader::new(process.stdout.take().unwrap());
        let (sender, lines) = channel();
        thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                println!("{line}");
                let _ = sender.send(line);
            }
        });
        Self {
            input: process.stdin.take(),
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
        writeln!(self.input.as_mut().unwrap(), "{line}").unwrap();
    }

    /// Sends the signal with this name.
    fn send(&self, signal: &str) {
        let process = self.process.id().to_string();
        let mut kill = Command::new("kill");
        assert!(
            kill.args(["-s", signal, &process])
                .status()
                .unwrap()
                .success()
        );
    }

    /// Waits for the end, and returns the exit code and the messages.
    fn end(mut self) -> (Option<i32>, String) {
        let status = end_of(&mut self.process).unwrap();
        let mut messages = String::new();
        let mut error = LimitedReader::new(self.process.stderr.take().unwrap());
        error.read_to_string(&mut messages).unwrap();
        (status.code(), messages)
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

/// The memory is a shared memory object, whose pages macOS cannot free before the next boot.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_vm_with_shared_memory_reboots() {
    let host = Host::new();
    let mut vm = Foreground::start(host.run(&[
        "--set=memory.shared=true",
        "--set=lifecycle.on_reboot=restart",
        "--extra-arguments=init=/bin/sh rw",
    ]));
    for boot in 1..=3 {
        vm.wait_for("Run /bin/sh as init process");
        // Most of the memory has another content at each boot.
        vm.enter("busybox mount -t tmpfs none /mnt");
        vm.enter("busybox dd if=/dev/urandom of=/mnt/data bs=1M count=96 2>/dev/null");
        vm.enter("sum=$(busybox md5sum </mnt/data)");
        vm.enter("[ \"$sum\" = \"$(busybox md5sum </mnt/data)\" ] && echo x >>/boots");
        vm.enter("busybox sync; echo boot: $(busybox wc -l </boots)");
        vm.wait_for(&format!("boot: {boot}"));
        vm.enter(if boot < 3 {
            "busybox reboot -f"
        } else {
            "busybox poweroff -f"
        });
    }
    let (code, messages) = vm.end();
    assert_eq!(code, Some(0), "{messages}");
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_vm_without_input_survives_the_end_of_its_terminal() {
    let host = Host::new();
    let kiln = host.run(&[]);
    // `nohup` ignores SIGHUP in the same way, but also redirects the output.
    let mut command = Command::new("sh");
    command.args(["-c", "trap '' HUP; exec \"$0\" \"$@\""]);
    command.arg(kiln.get_program()).args(kiln.get_args());
    command.current_dir(&*host.directory);
    for (name, value) in kiln.get_envs() {
        command.env(name, value.unwrap());
    }
    let mut vm = Foreground::start_with(command, Stdio::null());
    vm.wait_for("KILN-GUEST-BOOTED");
    vm.send("HUP");
    thread::sleep(Duration::from_millis(500));
    assert_eq!(vm.process.try_wait().unwrap(), None);
    vm.send("QUIT");
    vm.end();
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
    let started = run_program(&mut host.run(&["--detach", "--name=web"])).unwrap();
    assert!(started.status.success(), "{started:?}");
    wait_until("the guest boots", || {
        let log = host.output_of(&["logs", "web"]);
        log.contains("KILN-GUEST-BOOTED")
    });
    let state: Value = serde_json::from_str(&host.output_of(&["inspect", "web"])).unwrap();
    let process = state["process"]["id"].as_i64().unwrap();
    assert!(is_confined(process.try_into().unwrap()));
    host.output_of(&["pause", "web"]);
    assert!(host.output_of(&["ps"]).contains("paused"));
    host.output_of(&["resume", "web"]);
    assert!(host.output_of(&["ps"]).contains("running"));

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
        wait_until("the process listens", || is_served(&socket));
        parent.kill().unwrap();
        parent.wait().unwrap();
        wait_until("the process ends", || !is_served(&socket));
    }
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_missing_feature_is_named() {
    let host = Host::new();
    for (arguments, feature, alternative) in [
        (
            &["--net"][..],
            "network cards with the backend `automatic` or `tap`",
            "--net backend=user",
        ),
        (
            &["--net=backend=user,socket=x"],
            "network cards with a `socket`",
            "omit `socket`",
        ),
        (
            &["--disk=path=x,direct_io=true"],
            "disks with direct I/O",
            "set `direct_io` of the disk to `false`",
        ),
        (
            &["--set=memory.huge_pages=reserved-2MiB"],
            "reserved huge pages",
            "omit `memory.huge_pages`",
        ),
        (
            &["--detach", "--name=web", "--net=tap0"],
            "network cards with the backend `automatic` or `tap`",
            "--net backend=user",
        ),
    ] {
        let message = refusal(&run_program(&mut host.run(arguments)).unwrap());
        let expected = format!("{feature} require Linux");
        assert!(message.contains(&expected), "{arguments:?}: {message}");
        assert!(message.contains(alternative), "{arguments:?}: {message}");
    }
    let message = refusal(&run_program(&mut host.run(&["--cpus=255"])).unwrap());
    let expected = "`cpu.count`: 255 is invalid: the hypervisor of this host supports at most";
    assert!(message.contains(expected), "{message}");
    assert_eq!(host.output_of(&["ps"]).lines().count(), 1);
}

/// A guest with hotplug finds the caches in an ACPI table, and others in the device tree.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_guest_knows_the_caches_of_the_mac() {
    let size = |name: &str| {
        let output = run_program(Command::new("sysctl").args(["-n", name])).unwrap();
        let size: u32 = String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        format!("{}K", size >> 10)
    };
    let expected = [
        ("1 Data", "hw.l1dcachesize"),
        ("1 Instruction", "hw.l1icachesize"),
        ("2 Unified", "hw.l2cachesize"),
    ];
    let script = "cd /sys/devices/system/cpu/cpu1/cache; for cache in index*; do \
        echo CACHE $(busybox cat $cache/level $cache/type $cache/size); done";
    let host = Host::new();
    for arguments in [&[][..], &["--set=lifecycle.hotplug=true"]] {
        let shell = ["--cpus=2", "--extra-arguments=init=/bin/sh"];
        let mut vm = Foreground::start(host.run(&[&shell, arguments].concat()));
        vm.wait_for("Run /bin/sh as init process");
        vm.enter("busybox mount -t sysfs none /sys");
        vm.enter(script);
        for (cache, name) in expected {
            vm.wait_for(&format!("CACHE {cache} {}", size(name)));
        }
        vm.enter("busybox poweroff -f");
        assert_eq!(vm.end().0, Some(0));
    }
}

/// The processors of Macs do not support pages of 64 KiB. The kernel would stop without a message.
#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_kernel_with_an_unsupported_page_size_is_refused() {
    /// The position of the flags in the header of a kernel. Bits 1 and 2 are the page size.
    const FLAGS: usize = 24;
    let host = Host::new();
    let mut kernel = fs::read(lab_kernel()).unwrap();
    kernel[FLAGS] |= 0b110;
    let path = host.directory.join("kernel");
    fs::write(&path, kernel).unwrap();
    let option = format!("--kernel={}", path.display());
    let message = refusal(&run_program(&mut host.kiln(&["run", &option])).unwrap());
    assert!(message.contains("its pages have 64KiB"), "{message}");
    assert!(message.contains(path.to_str().unwrap()), "{message}");
    assert!(message.contains("KILN-E0409"), "{message}");
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_guest_continues_after_the_refusal_of_a_debugger() {
    let host = Host::new();
    let started = run_program(&mut host.run(&["--detach", "--name=web"])).unwrap();
    assert!(started.status.success(), "{started:?}");
    // The command to continue the guest, in the remote protocol of GDB.
    let commands = host.directory.join("commands");
    fs::write(&commands, "$c#63").unwrap();
    let mut debug = host.kiln(&["debug", "web"]);
    let output = run_program(debug.stdin(fs::File::open(&commands).unwrap())).unwrap();
    assert!(host.output_of(&["ps"]).contains("running"), "{output:?}");
    let message = refusal(&output);
    let expected = "debuggers of the guest kernel require Linux";
    assert!(message.contains(expected), "{message}");
}
