//! Tests of `kiln run` and `kiln console` on a terminal, with its keys and signals.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;
use std::{mem, thread};

use kiln_lab_files::{
    RunningProgram, end_of, kiln_program, open_terminal, run_program, wait_until,
};
use kiln_test_files::TestDirectory;
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use rustix::termios::{LocalModes, tcgetattr};

use crate::{SHELL, kiln_run_with_root, printed};

/// Maximum time to wait for guest output.
const DEADLINE: Duration = Duration::from_secs(60);

/// A `kiln run` process with a terminal as standard input and output.
struct Session {
    kiln: RunningProgram,
    /// The controlling side of the terminal.
    person: File,
    /// The side for programs.
    programs: OwnedFd,
    /// The output, in chunks.
    output: Receiver<String>,
    /// The complete output so far.
    seen: String,
}

impl Session {
    fn start(mut command: Command) -> Self {
        let (person, programs) = open_terminal().unwrap();
        let end = || Stdio::from(programs.try_clone().unwrap());
        command.stdin(end()).stdout(end()).stderr(end());
        let kiln = RunningProgram::start(&mut command).unwrap();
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
fn kiln_run_that_saves(name: &str) -> (Command, TestDirectory) {
    let directory = TestDirectory::new(name);
    let mut command = kiln_run_with_root();
    command.arg("--share").arg(&*directory);
    command.args(["--extra-arguments", SAVE_AT_THE_END]);
    command.process_group(0);
    (command, directory)
}

#[test]
#[ignore = "needs a lab host"]
fn a_signal_shuts_down_the_guest() {
    let (command, directory) = kiln_run_that_saves("signal");
    let session = Session::start(command);
    wait_until("the guest is ready", || directory.join("ready").exists());
    // Terminals and service managers send the signal to all processes of the group.
    kill_process_group(Pid::from_child(&session.kiln), Signal::TERM).unwrap();
    let (status, seen) = session.end();
    assert!(status.success(), "{status}: {seen}");
    assert!(directory.join("saved").exists(), "{seen}");
    assert!(!seen.contains("the VM was killed"), "{seen}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_closed_terminal_shuts_down_the_guest() {
    let (mut command, directory) = kiln_run_that_saves("closed");
    let (mut person, programs) = open_terminal().unwrap();
    let end = || Stdio::from(programs.try_clone().unwrap());
    command.stdin(end()).stdout(end()).stderr(end());
    let mut kiln = command.spawn().unwrap();
    drop((command, programs));
    rustix::io::ioctl_fionbio(&person, true).unwrap();
    wait_until("the guest is ready", || {
        // The guest blocks while the output buffer of the terminal is full.
        let _ = person.read(&mut [0; 4096]);
        directory.join("ready").exists()
    });
    // From this point, Kiln cannot write to the terminal.
    drop(person);
    kill_process_group(Pid::from_child(&kiln), Signal::HUP).unwrap();
    let status = end_of(&mut kiln).unwrap();
    assert!(status.success(), "{status}");
    assert!(directory.join("saved").exists());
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

#[test]
#[ignore = "needs a lab host"]
fn a_vm_that_starts_again_gets_the_terminal_back() {
    let directory = TestDirectory::new("restart");
    let mut command = kiln_run_with_root();
    command.args(["--name=web", "--set=lifecycle.on_stop=stay"]);
    command.args(["--extra-arguments", SHELL]);
    command.env("XDG_RUNTIME_DIR", &*directory);
    let mut session = Session::start(command);
    for _ in 0..2 {
        session.wait_for("# ");
        assert!(!session.is_in_normal_mode());
        session.type_keys(b"busybox poweroff -f\n");
        session.wait_for("run `kiln rm`");
        assert!(session.is_in_normal_mode());
        session.seen.clear();
        let mut start = Command::new(kiln_program());
        start.args(["start", "web"]);
        start.env("XDG_RUNTIME_DIR", &*directory);
        printed(&run_program(&mut start).unwrap(), 0);
        session.wait_for("press Ctrl-]");
    }
    session.type_keys(&[0x1d]);
    // The process stays after this stop too.
    session.wait_for("run `kiln rm`");
    session.send(Signal::INT);
    assert!(end_of(&mut session.kiln).unwrap().success());
}

#[test]
#[ignore = "needs a lab host"]
fn the_removal_of_a_stopped_vm_keeps_the_reason_for_its_end() {
    // The kernel panics if the init process exits.
    for (keys, code) in [(&b"busybox poweroff -f\n"[..], 0), (b"exit 1\n", 10)] {
        let directory = TestDirectory::new("removal");
        let mut command = kiln_run_with_root();
        command.args(["--name=web", "--set=lifecycle.on_stop=stay"]);
        command.args(["--extra-arguments", &format!("{SHELL} reboot=k panic=-1")]);
        command.env("XDG_RUNTIME_DIR", &*directory);
        let mut session = Session::start(command);
        session.wait_for("# ");
        session.type_keys(keys);
        session.wait_for("run `kiln rm`");
        let mut removal = Command::new(kiln_program());
        removal.args(["rm", "web"]);
        removal.env("XDG_RUNTIME_DIR", &*directory);
        printed(&run_program(&mut removal).unwrap(), 0);
        let (status, output) = session.end();
        assert_eq!(status.code(), Some(code), "{output}");
        assert!(!output.contains("was killed"), "{output}");
    }
}

/// A background VM with the name `web`. It is removed on drop.
struct Background(TestDirectory);

impl Background {
    /// Starts the VM with a shell as init.
    fn start() -> Self {
        let vm = Self(TestDirectory::new("console"));
        let mut command = kiln_run_with_root();
        command.args(["--detach", "--name=web", "--extra-arguments", SHELL]);
        command.env("XDG_RUNTIME_DIR", &*vm.0);
        command.env("KILN_IMAGES", vm.0.join("images"));
        printed(&run_program(command.stdin(Stdio::null())).unwrap(), 0);
        vm
    }

    /// Returns a command that uses the runtime directory of the VM.
    fn kiln(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(kiln_program());
        command.args(arguments).env("XDG_RUNTIME_DIR", &*self.0);
        command.env("KILN_IMAGES", self.0.join("images"));
        command
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        let _ = run_program(&mut self.kiln(&["rm", "--force", "web"]));
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_console_can_be_detached_and_attached() {
    let vm = Background::start();
    // Linux discards input that arrives before the shell opens the console.
    wait_until("the shell", || {
        let logs = run_program(&mut vm.kiln(&["logs", "web"]));
        printed(&logs.unwrap(), 0).0.contains("# ")
    });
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
