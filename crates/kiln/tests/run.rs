//! Integration tests of `kiln run` with Linux guests.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind, PipeReader, Read, Write, pipe};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use std::{env, mem, process, thread};

use kiln_lab_files::{end_of, kiln_program, lab_kernel, lab_root_disk, run_program};

use rustix::fs::{Mode, OFlags};
use rustix::io::ioctl_fionread;
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{LocalModes, tcgetattr};

/// Maximum time to wait for guest output.
const DEADLINE: Duration = Duration::from_secs(60);

/// The kernel command line of a guest with `/bin/sh` as init.
const SHELL: &str = "init=/bin/sh";

/// Returns `kiln run` with the kernel of the lab.
fn kiln_run() -> Command {
    let mut command = Command::new(kiln_program());
    command.arg("run");
    command.arg("--kernel").arg(lab_kernel());
    command
}

/// Returns `kiln run` with the kernel and the root filesystem of the lab.
fn kiln_run_with_root() -> Command {
    let mut disk = std::ffi::OsString::from("read_only=true,path=");
    disk.push(lab_root_disk());
    let mut command = kiln_run();
    command.arg("--disk").arg(disk);
    command
}

/// Returns the output of a program, and checks its exit code.
fn printed(output: &Output, expected_code: i32) -> (String, String) {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let (standard, error) = (text(&output.stdout), text(&output.stderr));
    println!("{standard}\n{error}");
    assert_eq!(
        output.status.code(),
        Some(expected_code),
        "{}",
        output.status
    );
    (standard, error)
}

#[test]
#[ignore = "needs a lab host"]
fn guest_shutdown_exits_successfully() {
    let mut command = kiln_run_with_root();
    // `stty` waits until the console has printed all output. Linux does not wait for this when init
    // exits.
    command.args(["--cpus=2", "--memory=256MiB"]);
    command.args([
        "--extra-arguments",
        "init=/bin/sh -- -c \"echo HELLO; busybox stty sane; busybox reboot -f\"",
    ]);
    let (output, error) = printed(&run_program(command.stdin(Stdio::null())).unwrap(), 0);
    assert!(output.contains("\nHELLO\r\n"));
    assert_eq!(error, "");
}

#[test]
#[ignore = "needs a lab host"]
fn a_spec_file_is_combined_with_options() {
    let directory = env::temp_dir().join(format!("kiln-run-{}", process::id()));
    fs::create_dir(&directory).unwrap();
    let file = directory.join("vm.toml");
    let text = "serial = { output = 'file', path = 'console.log' }\nmemory.size = '256MiB'\n";
    fs::write(&file, text).unwrap();
    let mut command = kiln_run();
    command.arg("-f").arg(&file).stdin(Stdio::null());
    let result = run_program(&mut command);
    // A relative path in the spec file is relative to the directory of the file.
    let console = fs::read_to_string(directory.join("console.log"));
    fs::remove_dir_all(&directory).unwrap();
    let (output, error) = printed(&result.unwrap(), 10);
    assert_eq!(output, "");
    assert!(error.contains("KILN-E0907"), "{error}");
    assert!(console.unwrap().contains("Unable to mount root fs"));
}

#[test]
#[ignore = "needs a lab host"]
fn a_created_fifo_receives_the_console_output() {
    let path = env::temp_dir().join(format!("kiln-fifo-{}", process::id()));
    let mut command = kiln_run_with_root();
    command.arg(format!("--serial=output=fifo,path={}", path.display()));
    command.args([
        "--extra-arguments",
        "init=/bin/sh -- -c \"echo HELLO; busybox stty sane; busybox reboot -f\"",
    ]);
    let mut kiln = command.stdin(Stdio::null()).spawn().unwrap();
    let deadline = Instant::now() + DEADLINE;
    while !path.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    let fifo = File::open(&path);
    let _ = fs::remove_file(&path);
    let mut output = String::new();
    fifo.unwrap().read_to_string(&mut output).unwrap();
    assert!(end_of(&mut kiln).unwrap().success());
    assert!(output.starts_with("[    0.000000] "), "{output}");
    assert!(output.contains("\nHELLO\r\n"), "{output}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_managed_network_is_removed_with_a_killed_vm() {
    let kiln = kiln_run_with_root();
    // The host is a private network namespace.
    let mut command = Command::new("unshare");
    // Without the trap, a VM that outlives a failed script would keep the output of the script
    // open.
    let script = "left() { ip -o link; nft list ruleset; }; \
        \"$@\" </dev/null & \
        trap \"kill -9 $! 2>/dev/null\" EXIT; \
        until left | grep -q 'kiln.*UP'; do kill -0 $! || exit 3; sleep 0.02; done; \
        left | grep -q 'table ip kiln' || exit 4; \
        kill -9 $!; wait $!; \
        for attempt in $(seq 100); do left | grep -q kiln || exit 0; sleep 0.05; done; \
        left; exit 5";
    command.args(["--net", "sh", "-c", script, "sh"]);
    command.arg(kiln.get_program()).args(kiln.get_args());
    command.args(["--net", "--extra-arguments", SHELL]);
    // After Kiln is killed, its runtime files remain until the VM is removed.
    let directory = env::temp_dir().join(format!("kiln-killed-{}", process::id()));
    fs::create_dir(&directory).unwrap();
    let result = run_program(command.env("XDG_RUNTIME_DIR", &directory));
    fs::remove_dir_all(&directory).unwrap();
    printed(&result.unwrap(), 0);
}

#[test]
#[ignore = "needs a lab host"]
fn missing_network_privileges_are_reported() {
    let kiln = kiln_run();
    let mut command = Command::new("setpriv");
    command.args(["--bounding-set=-all", "--inh-caps=-all"]);
    command.arg(kiln.get_program()).args(kiln.get_args());
    let result = run_program(command.arg("--net").stdin(Stdio::null()));
    let (_, error) = printed(&result.unwrap(), 1);
    assert!(error.contains("KILN-E0411"));
    assert!(error.contains("CAP_NET_ADMIN and CAP_SYS_ADMIN"));
}

// aarch64 has no triple faults.
#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a lab host"]
fn a_guest_crash_has_a_distinct_exit_code() {
    // With `reboot=t`, Linux restarts through a triple fault.
    let mut command = kiln_run_with_root();
    command.args(["--arguments", "console=ttyS0 root=/dev/vda ro reboot=t"]);
    command.args([
        "--extra-arguments",
        "init=/bin/sh -- -c \"busybox reboot -f\"",
    ]);
    let (_, error) = printed(&run_program(command.stdin(Stdio::null())).unwrap(), 10);
    assert!(error.contains("KILN-E0902"));
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_with_all_devices_removes_its_files() {
    let directory = env::temp_dir().join(format!("kiln-devices-{}", process::id()));
    fs::create_dir(&directory).unwrap();
    let data = directory.join("data.img");
    File::create(&data).unwrap().set_len(1 << 20).unwrap();
    let kiln = kiln_run_with_root();
    // The tap device is in a private network namespace.
    let mut command = Command::new("unshare");
    let script = "ip tuntap add tap0 mode tap vnet_hdr && ip link set tap0 up && exec \"$@\"";
    command.args(["--net", "sh", "-c", script, "sh"]);
    command.arg(kiln.get_program()).args(kiln.get_args());
    command.args(["--net=tap0", "--disk=data.img", "--vsock=vm.sock"]);
    command.arg("--extra-arguments");
    command.arg(
        "init=/bin/sh -- -c \"busybox ifconfig eth0 up; \
         echo KILN | dd of=/dev/vdb conv=fsync; busybox ls /dev; busybox stty sane; busybox reboot -f\"",
    );
    command.current_dir(&directory).stdin(Stdio::null());
    let result = run_program(&mut command);
    let left: Vec<_> = fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    let written = fs::read(&data);
    fs::remove_dir_all(&directory).unwrap();
    let (output, error) = printed(&result.unwrap(), 0);
    assert!(output.contains("vsock"));
    assert_eq!(error, "");
    assert!(written.unwrap().starts_with(b"KILN\n"));
    assert_eq!(left, ["data.img"]);
}

#[test]
#[ignore = "needs a lab host"]
fn invalid_options_are_reported_before_the_start() {
    let output_with =
        |arguments: &[&str]| run_program(kiln_run().args(arguments).stdin(Stdio::null())).unwrap();
    let (_, error) = printed(&output_with(&["--memory=5000B"]), 2);
    assert!(error.contains("KILN-E0205"));
    let (_, error) = printed(&output_with(&["--disk=/nowhere"]), 1);
    assert!(error.contains("KILN-E0401"));
    // A detached VM with `on_stop=exit` could not report its exit status.
    let (_, error) = printed(
        &output_with(&["--detach", "--set=lifecycle.on_stop=exit"]),
        2,
    );
    assert!(error.contains("KILN-E0205"), "{error}");
}

/// A `kiln run` process with a terminal as standard input and output.
struct Session {
    kiln: Child,
    /// The controlling side of the terminal.
    person: File,
    /// The side for programs.
    programs: OwnedFd,
    /// The output, in chunks.
    output: Receiver<String>,
    /// The complete output so far.
    seen: String,
}

/// Opens a terminal, and returns the controlling side and the side for programs.
fn open_terminal() -> (File, OwnedFd) {
    let person = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC);
    let person = person.unwrap();
    grantpt(&person).unwrap();
    unlockpt(&person).unwrap();
    let name = ptsname(&person, Vec::new()).unwrap();
    let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC;
    let programs = rustix::fs::open(name, flags, Mode::empty()).unwrap();
    (person.into(), programs)
}

impl Session {
    fn start(mut command: Command) -> Self {
        let (person, programs) = open_terminal();
        let end = || Stdio::from(programs.try_clone().unwrap());
        command.stdin(end()).stdout(end()).stderr(end());
        let kiln = command.spawn().unwrap();
        let mut reader = person.try_clone().unwrap();
        let (sender, output) = channel();
        thread::spawn(move || {
            let mut bytes = [0; 4096];
            loop {
                match reader.read(&mut bytes) {
                    Ok(count) => {
                        let text = String::from_utf8_lossy(&bytes[..count]).into_owned();
                        if sender.send(text).is_err() {
                            return;
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    // The other side of the terminal is closed.
                    Err(_) => return,
                }
            }
        });
        Self {
            kiln,
            person,
            programs,
            output,
            seen: String::new(),
        }
    }

    fn wait_for(&mut self, text: &str) {
        while !self.seen.contains(text) {
            let more = self.output.recv_timeout(DEADLINE);
            assert!(more.is_ok(), "no {text:?}: {more:?}:\n{}", self.seen);
            self.seen.push_str(&more.unwrap());
        }
    }

    fn type_keys(&mut self, keys: &[u8]) {
        self.person.write_all(keys).unwrap();
    }

    /// Sends a signal to the Kiln process.
    fn send(&self, signal: Signal) {
        kill_process(Pid::from_child(&self.kiln), signal).unwrap();
    }

    /// Returns whether the terminal itself processes keys such as Ctrl-C, as in the normal mode of
    /// a shell.
    fn is_in_normal_mode(&self) -> bool {
        let modes = tcgetattr(&self.programs).unwrap().local_modes;
        modes.contains(LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG)
    }

    /// Waits for the end of Kiln, and returns its exit status and the terminal output.
    fn end(mut self) -> (ExitStatus, String) {
        let status = end_of(&mut self.kiln).unwrap();
        while let Ok(more) = self.output.recv_timeout(Duration::from_millis(100)) {
            self.seen.push_str(&more);
        }
        (status, mem::take(&mut self.seen))
    }

    /// Checks that Kiln exits successfully and restores the terminal mode.
    fn expect_end(mut self, notice: &str) {
        self.wait_for(notice);
        assert!(end_of(&mut self.kiln).unwrap().success());
        assert!(self.is_in_normal_mode());
    }
}

/// Kills the process if the test fails.
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.kiln.kill();
        let _ = self.kiln.wait();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn the_escape_sequence_ends_the_console() {
    let mut command = kiln_run_with_root();
    command.args(["--extra-arguments", SHELL]);
    let mut session = Session::start(command);
    session.wait_for("# ");
    assert!(!session.is_in_normal_mode());
    // Ctrl-C is sent to the guest.
    session.type_keys(b"\x03echo SUM $((20 + 22))\n");
    session.wait_for("SUM 42");
    session.type_keys(&[0x1d]);
    session.expect_end("the VM was killed");
}

#[test]
#[ignore = "needs a lab host"]
fn an_unresponsive_guest_is_killed_after_the_timeout() {
    // A shell does not react to the power button.
    let start = |timeout| {
        let mut command = kiln_run_with_root();
        command.args(["--extra-arguments", SHELL, timeout]);
        let mut session = Session::start(command);
        session.wait_for("# ");
        session
    };
    let mut timed_out = start("--set=lifecycle.shutdown_timeout_ms=300");
    timed_out.send(Signal::TERM);
    timed_out.wait_for("the guest did not shut down within 0.3 s");
    timed_out.expect_end("the VM was killed");

    let mut impatient = start("--set=lifecycle.shutdown_timeout_ms=3600000");
    impatient.send(Signal::INT);
    impatient.wait_for("send the signal again to kill the VM");
    impatient.send(Signal::INT);
    impatient.expect_end("the VM was killed");

    let quit = start("--set=lifecycle.shutdown_timeout_ms=3600000");
    quit.send(Signal::QUIT);
    quit.expect_end("the VM was killed");
}

/// A guest script that mounts a shared directory, and writes a file into it when the power button
/// is pressed.
const SAVE_AT_THE_END: &str = "init=/bin/sh -- -c \"busybox mount -t virtiofs share0 /mnt; \
    exec 3</dev/input/event0; echo >/mnt/ready; busybox head -c 1 <&3 >/dev/null; \
    echo >/mnt/saved; busybox poweroff -f\"";

/// Returns `kiln run` with this guest and a new shared directory. The process has its own process
/// group.
fn kiln_run_that_saves(name: &str) -> (Command, PathBuf) {
    let directory = env::temp_dir().join(format!("kiln-run-{name}-{}", process::id()));
    fs::create_dir(&directory).unwrap();
    let mut command = kiln_run_with_root();
    command.arg("--share").arg(&directory);
    command.args(["--extra-arguments", SAVE_AT_THE_END]);
    command.process_group(0);
    (command, directory)
}

#[test]
#[ignore = "needs a lab host"]
fn a_signal_shuts_down_the_guest() {
    let (command, directory) = kiln_run_that_saves("signal");
    let session = Session::start(command);
    let deadline = Instant::now() + DEADLINE;
    while !directory.join("ready").exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    // Terminals and service managers send the signal to all processes of the group.
    kill_process_group(Pid::from_child(&session.kiln), Signal::TERM).unwrap();
    let (status, seen) = session.end();
    let has_saved = directory.join("saved").exists();
    fs::remove_dir_all(&directory).unwrap();
    assert!(status.success(), "{status}: {seen}");
    assert!(has_saved, "{seen}");
    assert!(!seen.contains("the VM was killed"), "{seen}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_closed_terminal_shuts_down_the_guest() {
    let (mut command, directory) = kiln_run_that_saves("closed");
    let (mut person, programs) = open_terminal();
    let end = || Stdio::from(programs.try_clone().unwrap());
    command.stdin(end()).stdout(end()).stderr(end());
    let mut kiln = command.spawn().unwrap();
    drop((command, programs));
    rustix::io::ioctl_fionbio(&person, true).unwrap();
    let deadline = Instant::now() + DEADLINE;
    while !directory.join("ready").exists() && Instant::now() < deadline {
        // The guest blocks while the output buffer of the terminal is full.
        let _ = person.read(&mut [0; 4096]);
        thread::sleep(Duration::from_millis(1));
    }
    // From this point, Kiln cannot write to the terminal.
    drop(person);
    kill_process_group(Pid::from_child(&kiln), Signal::HUP).unwrap();
    let status = end_of(&mut kiln).unwrap();
    let has_saved = directory.join("saved").exists();
    fs::remove_dir_all(&directory).unwrap();
    assert!(status.success() && has_saved, "{status}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_stopped_vm_can_keep_its_process() {
    let mut command = kiln_run_with_root();
    command.args(["--extra-arguments", SHELL, "--set=lifecycle.on_stop=stay"]);
    let mut session = Session::start(command);
    session.wait_for("# ");
    session.type_keys(b"busybox poweroff -f\n");
    session.wait_for("press Ctrl-C");
    // In its normal mode, the terminal generates this signal for Ctrl-C.
    assert!(session.is_in_normal_mode());
    session.send(Signal::INT);
    assert!(end_of(&mut session.kiln).unwrap().success());
}

/// Returns whether a process ends within a time limit.
fn ends_within(kiln: &mut Child, limit: Duration) -> bool {
    let started = Instant::now();
    while started.elapsed() < limit {
        if kiln.try_wait().unwrap().is_some() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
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
    let mut messages = BufReader::new(kiln.stderr.take().unwrap()).lines();
    let warning = messages.next().unwrap().unwrap();
    assert!(warning.contains("not written in time"), "{warning}");
    // The warning precedes the end of the VM.
    assert!(!ends_within(&mut kiln, Duration::from_secs(1)));
    (kiln, output)
}

#[test]
#[ignore = "needs a lab host"]
fn a_slow_reader_receives_all_output_of_a_stopped_guest() {
    let (mut kiln, mut output) = stopped_guest_with_unread_output();
    let mut seen = String::new();
    output.read_to_string(&mut seen).unwrap();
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
    let deadline = Instant::now() + DEADLINE;
    let mut before = 0;
    loop {
        let size = ioctl_fionread(&unread).unwrap();
        if size > 0 && size == before {
            break;
        }
        assert!(Instant::now() < deadline, "the pipe is never full");
        before = size;
        thread::sleep(Duration::from_millis(500));
    }
    kill_process(Pid::from_child(&kiln), Signal::TERM).unwrap();
    let has_ended = ends_within(&mut kiln, Duration::from_secs(10));
    let _ = kiln.kill();
    assert!(has_ended && end_of(&mut kiln).unwrap().success());
}

/// A background VM with the name `web`. It is removed on drop.
struct Background(PathBuf);

impl Background {
    /// Starts the VM with a shell as init.
    fn start() -> Self {
        let directory = env::temp_dir().join(format!("kiln-console-{}", process::id()));
        fs::create_dir(&directory).unwrap();
        let vm = Self(directory);
        let mut command = kiln_run_with_root();
        command.args(["--detach", "--name=web", "--extra-arguments", SHELL]);
        command.env("XDG_RUNTIME_DIR", &vm.0);
        command.env("KILN_IMAGES", vm.0.join("images"));
        printed(&run_program(command.stdin(Stdio::null())).unwrap(), 0);
        vm
    }

    /// Returns a command that uses the runtime directory of the VM.
    fn kiln(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(kiln_program());
        command.args(arguments).env("XDG_RUNTIME_DIR", &self.0);
        command.env("KILN_IMAGES", self.0.join("images"));
        command
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        let _ = self.kiln(&["rm", "--force", "web"]).output();
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_console_can_be_detached_and_attached() {
    let vm = Background::start();
    // Linux discards input that arrives before the shell opens the console.
    let started = Instant::now();
    loop {
        let (printed, _) = printed(&run_program(&mut vm.kiln(&["logs", "web"])).unwrap(), 0);
        if printed.contains("# ") {
            break;
        }
        assert!(started.elapsed() < DEADLINE, "the shell does not answer");
        thread::sleep(Duration::from_millis(50));
    }
    for word in ["FIRST", "SECOND"] {
        let mut session = Session::start(vm.kiln(&["console", "web"]));
        session.wait_for("press Ctrl-] to detach");
        // Ctrl-C is sent to the guest.
        session.type_keys(format!("\x03echo {word} $((20 + 22))\n").as_bytes());
        session.wait_for(&format!("{word} 42"));
        assert!(!session.is_in_normal_mode());
        session.type_keys(&[0x1d]);
        session.expect_end("detached from the console of `web`");
    }
}
