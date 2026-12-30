//! A user of the command line with a private runtime directory.

use std::os::unix::fs::{MetadataExt, chown};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use std::{env, fs, process, thread};

use kiln_lab_files::{kiln_program, lab_kernel, lab_root_disk, run_program};

use serde_json::Value;

use crate::kill;

/// Maximum time to wait for any condition.
const DEADLINE: Duration = Duration::from_secs(60);

/// A guest script that only runs the agent, which finds the clock and the vCPUs in `/sys`.
pub(crate) const AGENT: &str = "busybox mount -t devtmpfs none /dev; busybox mount -t proc none /proc; \
    busybox mount -t sysfs none /sys; exec kiln-agent";

/// A guest script that counts continuously.
pub(crate) const COUNT: &str =
    "i=0; while true; do echo COUNT $i; i=$((i + 1)); busybox usleep 20000; done";

/// A user with VMs that are not visible to other users.
pub(crate) struct User {
    /// The runtime directory.
    pub(crate) directory: PathBuf,
    /// The program `kiln` that the user runs.
    pub(crate) program: PathBuf,
    /// The user ID and the group ID, if they differ from those of the test process.
    ids: Option<(u32, u32)>,
}

/// The output and the exit code of a command.
#[derive(Debug)]
pub(crate) struct Outcome {
    pub(crate) code: Option<i32>,
    pub(crate) output: String,
    pub(crate) error: String,
}

impl Outcome {
    /// Runs a command, and waits until it exits.
    pub(crate) fn of(mut command: Command) -> Self {
        let output = run_program(&mut command).unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        Self {
            code: output.status.code(),
            output: text(output.stdout),
            error: text(output.stderr),
        }
    }
}

/// A directory on a disk, because `/tmp` can be a tmpfs. It is removed on drop.
pub(crate) struct Storage(String);

impl Storage {
    pub(crate) fn new(name: &str) -> Self {
        let path = format!("/var/tmp/kiln-{name}-{}", process::id());
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    pub(crate) fn path(&self) -> &str {
        &self.0
    }

    /// Returns the path of a file in the directory.
    pub(crate) fn at(&self, name: &str) -> String {
        format!("{}/{name}", self.0)
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl User {
    pub(crate) fn new() -> Self {
        Self::with_program(kiln_program())
    }

    /// Returns a user who runs another version of `kiln`.
    pub(crate) fn with_program(program: PathBuf) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let directory = env::temp_dir().join(format!("kiln-user-{}-{number}", process::id()));
        fs::create_dir(&directory).unwrap();
        Self {
            directory,
            program,
            ids: None,
        }
    }

    /// Returns a user whose only privilege is access to KVM.
    pub(crate) fn unprivileged() -> Self {
        const NOBODY: u32 = 65_534;
        let mut user = Self::new();
        let group = fs::metadata("/dev/kvm").unwrap().gid();
        chown(&user.directory, Some(NOBODY), Some(group)).unwrap();
        user.ids = Some((NOBODY, group));
        user
    }

    /// Selects the directories of this user for a command, such as a shell that runs `kiln`.
    pub(crate) fn select_directories(&self, command: &mut Command) {
        command
            .env("XDG_RUNTIME_DIR", &self.directory)
            .env("KILN_IMAGES", self.directory.join("images"));
    }

    pub(crate) fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        self.select_directories(&mut command);
        command
            .args(arguments)
            .env("DOCKER_CONFIG", &self.directory)
            .env("KILN_KERNEL", lab_kernel());
        command.stdin(Stdio::null());
        if let Some((user, group)) = self.ids {
            command.uid(user).gid(group);
        }
        command
    }

    /// Runs a command, and returns its outcome.
    pub(crate) fn try_kiln(&self, arguments: &[&str]) -> Outcome {
        Outcome::of(self.command(arguments))
    }

    /// Runs a command that must succeed, and returns its output.
    pub(crate) fn kiln(&self, arguments: &[&str]) -> String {
        let outcome = self.try_kiln(arguments);
        assert_eq!(outcome.code, Some(0), "{arguments:?}: {outcome:?}");
        assert_eq!(outcome.error, "", "{arguments:?}");
        outcome.output
    }

    /// Runs a command that must fail with this exit code and this error code.
    pub(crate) fn expect_failure(&self, arguments: &[&str], code: i32, error: &str) {
        let outcome = self.try_kiln(arguments);
        assert_eq!(outcome.code, Some(code), "{arguments:?}: {outcome:?}");
        assert!(outcome.error.contains(error), "{arguments:?}: {outcome:?}");
    }

    /// Runs a command with the options of a VM that executes a script.
    pub(crate) fn run_script(&self, how: &[&str], name: &str, script: &str) -> String {
        self.run_script_with(how, name, script, &[])
    }

    /// Runs the same command for a VM with additional disks.
    pub(crate) fn run_script_with(
        &self,
        how: &[&str],
        name: &str,
        script: &str,
        disks: &[&str],
    ) -> String {
        let command = self.script_command(how, name, script, disks);
        let outcome = Outcome::of(command);
        assert_eq!(
            (outcome.code, &*outcome.error),
            (Some(0), ""),
            "{outcome:?}"
        );
        outcome.output
    }

    /// Returns this command.
    pub(crate) fn script_command(
        &self,
        how: &[&str],
        name: &str,
        script: &str,
        disks: &[&str],
    ) -> Command {
        let kernel = format!("--kernel={}", lab_kernel().display());
        let disk = lab_root_disk();
        let disk = format!("--disk=read_only=true,path={}", disk.display());
        let script = format!("--extra-arguments=init=/bin/sh -- -c \"{script}\"");
        let name = format!("--name={name}");
        let vm = [&*name, &kernel, &disk, &script, "--memory=128MiB"];
        self.command(&[how, &vm, disks].concat())
    }

    /// Returns the output of `kiln inspect`.
    pub(crate) fn inspect(&self, name: &str) -> Value {
        serde_json::from_str(&self.kiln(&["inspect", name])).unwrap()
    }

    /// Kills the processes of all VMs and removes the runtime directory, as a restart of the host
    /// does.
    pub(crate) fn restart_host(&self) {
        let list: Value = serde_json::from_str(&self.kiln(&["ps", "--output=json"])).unwrap();
        for vm in list["vms"].as_array().unwrap() {
            let id = &vm["process"]["id"];
            kill(id);
            let process = format!("/proc/{id}");
            wait("the end of a process", || !Path::new(&process).exists());
        }
        self.empty_runtime_directory();
    }

    /// Removes the runtime directory, but not the processes of the VMs.
    pub(crate) fn empty_runtime_directory(&self) {
        fs::remove_dir_all(self.directory.join("kiln")).unwrap();
    }

    /// Returns the names and states in the output of `kiln ps`.
    pub(crate) fn list(&self) -> Vec<(String, String)> {
        let list: Value = serde_json::from_str(&self.kiln(&["ps", "--output=json"])).unwrap();
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        let vms = list["vms"].as_array().unwrap().iter();
        vms.map(|vm| (text(&vm["name"]), text(&vm["state"])))
            .collect()
    }

    pub(crate) fn wait_for_state(&self, name: &str, state: &str) -> Value {
        let mut vm = Value::Null;
        wait(state, || {
            vm = self.inspect(name);
            vm["state"] == state
        });
        vm
    }

    /// Waits until the guest has printed a text.
    pub(crate) fn wait_for_output(&self, name: &str, text: &str) {
        wait(text, || self.kiln(&["logs", name]).contains(text));
    }

    /// Prints the state of a VM, its use of the CPUs, and the end of its log, which show why a test
    /// failed.
    fn describe(&self, name: &str) {
        const LINES: usize = 25;
        let vm = self.try_kiln(&["inspect", name]).output;
        let vm: Value = serde_json::from_str(&vm).unwrap_or_default();
        eprintln!("{name}: {}, stop: {}", vm["state"], vm["stop"]);
        let metrics = self.try_kiln(&["metrics", name]).output;
        for line in metrics.lines().filter(|line| line.starts_with("kiln_vcpu")) {
            eprintln!("  {line}");
        }
        let log = self.try_kiln(&["logs", name]).output;
        let lines: Vec<_> = log.lines().collect();
        for line in &lines[lines.len().saturating_sub(LINES)..] {
            eprintln!("  {line}");
        }
    }

    /// Kills the processes that `kiln ps` does not show, such as a server without a VM, or a VM
    /// without its runtime directory. Each of them has inherited the variable with the directory.
    fn kill_remaining_processes(&self) {
        let variable = format!("XDG_RUNTIME_DIR={}", self.directory.display());
        let is_of_user = |process: &Path| {
            let variables = fs::read(process.join("environ")).unwrap_or_default();
            let mut variables = variables.split(|byte| *byte == 0);
            variables.any(|other| other == variable.as_bytes())
        };
        for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
            let id = entry.file_name();
            if is_of_user(&entry.path()) {
                // The process may end by itself at this time.
                let _ = Command::new("kill").arg("-9").arg(id).status();
            }
        }
    }

    /// Checks that no VM of this user exists.
    pub(crate) fn expect_no_vms(&self) {
        assert_eq!(self.list(), []);
        let left = fs::read_dir(self.directory.join("kiln")).unwrap();
        assert_eq!(left.count(), 0);
    }
}

/// Waits until a condition is true.
pub(crate) fn wait(what: &str, mut condition: impl FnMut() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < DEADLINE, "not in time: {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Removes the VMs and the processes if the test fails.
impl Drop for User {
    fn drop(&mut self) {
        let list = self.try_kiln(&["ps", "--output=json"]).output;
        let list: Value = serde_json::from_str(&list).unwrap_or_default();
        for vm in list["vms"].as_array().into_iter().flatten() {
            let name = vm["name"].as_str().unwrap_or_default();
            if thread::panicking() {
                self.describe(name);
            }
            self.try_kiln(&["rm", "--force", name]);
        }
        self.kill_remaining_processes();
        let _ = fs::remove_dir_all(&self.directory);
    }
}
