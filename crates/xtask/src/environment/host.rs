//! Lab hosts, which are machines with KVM that jobs reach over SSH.

use std::error::Error;
use std::fs::{self, File};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use super::job::{Files, Job, Program};
use super::lab_host::{LabHost, Shared};
use crate::architecture::Architecture;
use crate::process::{self, ProcessError};

/// The directory for all files of Kiln on a lab host.
const LAB_DIRECTORY: &str = "/var/lib/kiln-lab";

/// The limit of processes and threads on a permanent host. A faulty test or benchmark that starts
/// processes without end then fails, and leaves the host usable.
const TASK_LIMIT: u32 = 8000;

/// The limit on a rented host, for benchmarks with 1,000 VMs.
const RENTED_TASK_LIMIT: u32 = 100_000;

/// The time between two copies of the results of a running benchmark.
const SAVE_INTERVAL: Duration = Duration::from_mins(1);

/// The options of rsync for a compressed transfer that stores runs of zeros as holes. Kiln starts
/// a sparse kernel image faster (decision 0151).
const COMPACT: [&str; 2] = ["--compress", "--sparse"];

/// A lab host.
#[derive(Debug)]
pub(crate) struct Host {
    /// The SSH destination.
    destination: String,
    /// The options of SSH.
    options: Vec<String>,
    /// The architecture.
    architecture: Architecture,
    /// The CPUs for scripts.
    processors: String,
    /// The limit of processes and threads for programs and scripts.
    task_limit: u32,
    /// The rules for a host that also has another purpose.
    shared: Option<Shared>,
}

impl Host {
    /// Returns the permanent host with this description.
    pub(super) fn permanent(host: LabHost) -> Self {
        Self {
            destination: host.destination,
            options: Vec::new(),
            architecture: host.architecture,
            processors: host.processors,
            task_limit: TASK_LIMIT,
            shared: host.shared,
        }
    }

    /// Returns a rented host with this address, which has no other purpose. The file `known_hosts`
    /// must not exist: another host may have had the same address before.
    pub(super) fn rented(
        address: &str,
        architecture: Architecture,
        known_hosts: &Path,
        private_key: &Path,
    ) -> Self {
        let options = [
            "ConnectTimeout=10".to_owned(),
            // A lost connection becomes an error after two minutes.
            "ServerAliveInterval=15".to_owned(),
            "ServerAliveCountMax=8".to_owned(),
            "StrictHostKeyChecking=accept-new".to_owned(),
            "LogLevel=ERROR".to_owned(),
            format!("UserKnownHostsFile={}", known_hosts.display()),
            format!("IdentityFile={}", private_key.display()),
        ];
        Self {
            destination: format!("root@{address}"),
            options: options.to_vec(),
            architecture,
            // The tests start as many threads as they have CPUs, and each thread starts VMs.
            processors: "1-7".to_owned(),
            task_limit: RENTED_TASK_LIMIT,
            shared: None,
        }
    }

    /// Returns whether the host accepts connections.
    pub(super) fn is_reachable(&self) -> bool {
        let mut ssh = self.ssh_command();
        ssh.args([&self.destination, "true"]);
        ssh.stdin(Stdio::null()).stderr(Stdio::null());
        ssh.status().is_ok_and(|status| status.success())
    }

    /// Prepares a new rented host: it powers off after this time, forwards packets for guests, and
    /// gets these packages.
    pub(super) fn prepare(&self, minutes: u32, packages: &[&str]) -> Result<(), ProcessError> {
        let mut ssh = self.ssh_command();
        process::run(ssh.arg(&self.destination).arg(format!(
            "mkdir -p {LAB_DIRECTORY} && shutdown --poweroff +{minutes} 2>/dev/null \
             && sysctl --quiet --write net.ipv4.ip_forward=1"
        )))?;
        let packages: Vec<_> = packages.iter().map(|&name| name.to_owned()).collect();
        self.run_script(None, "lab/infrastructure/prepare-host.sh", &packages, &[])
    }

    /// Returns the architecture.
    pub(crate) fn architecture(&self) -> Architecture {
        self.architecture
    }

    /// Checks the services of the host before and after a job, runs the job, and copies its
    /// results to the directory `results`.
    pub(super) fn run(&self, job: &Job, results: &Path) -> Result<(), Box<dyn Error>> {
        self.check()?;
        self.copy(&job.files)?;
        // The results can be copied before the program has created the first one.
        let directories = job.results.iter().map(|name| quote(name));
        let directories: Vec<_> = directories.collect();
        self.ssh(&format!("mkdir -p . {}", directories.join(" ")), None)?;
        let finished = match job.program {
            Program::Script(script) | Program::PrivilegedScript(script) => {
                self.run_script(None, script, &job.arguments, &job.assignments())
            }
            Program::Benchmark(program) if self.shared.is_none() => {
                self.saving_results(job, results, || self.run_benchmark(program, &job.arguments))
            }
            Program::Benchmark(program) => self.run_benchmark(program, &job.arguments),
        };
        let copied = self.copy_results(job, results);
        self.check()?;
        finished?;
        copied
    }

    /// Checks the other services of the host. A host with no other purpose needs no check.
    pub(crate) fn check(&self) -> Result<(), ProcessError> {
        let Some(shared) = &self.shared else {
            return Ok(());
        };
        let script = "lab/infrastructure/check-host.sh";
        self.run_script(None, script, &shared.services, &[])
    }

    /// Copies files to the host.
    pub(crate) fn copy(&self, files: &[Files]) -> Result<(), ProcessError> {
        // rsync creates only the last component of a path.
        let directories = files.iter().map(|files| quote(files.destination()));
        let directories: Vec<_> = directories.map(|name| format!("./{name}")).collect();
        self.ssh(&format!("mkdir -p {}", directories.join(" ")), None)?;
        for group in files {
            let mut command = self.rsync();
            command
                .args(["--recursive", "--perms", "--times"])
                .args(COMPACT);
            match group {
                // With a trailing slash, rsync copies the contents of a directory.
                Files::Directory { from, .. } => command.arg("--delete").arg(from.join("")),
                Files::Single { from, .. } => command.args(from),
            };
            process::run(command.arg(self.path(group.destination())))?;
        }
        Ok(())
    }

    /// Runs a program of a job, and copies the results so far at regular intervals. AWS can reclaim
    /// a spot instance at any time, two minutes after a notice.
    fn saving_results<T>(&self, job: &Job, results: &Path, program: impl FnOnce() -> T) -> T {
        thread::scope(|scope| {
            let (running, end) = mpsc::channel::<()>();
            scope.spawn(move || {
                while end.recv_timeout(SAVE_INTERVAL) == Err(RecvTimeoutError::Timeout) {
                    if let Err(error) = self.copy_results(job, results) {
                        eprintln!("cannot save the results so far: {error}");
                    }
                }
            });
            let finished = program();
            drop(running);
            finished
        })
    }

    /// Copies the results of a job to the directory `results`.
    fn copy_results(&self, job: &Job, results: &Path) -> Result<(), Box<dyn Error>> {
        let mut names = job.results.iter();
        names.try_for_each(|name| self.copy_back(name, &results.join(name)))
    }

    /// Replaces the local directory `to` with a directory of the host.
    pub(super) fn copy_back(&self, name: &str, to: &Path) -> Result<(), Box<dyn Error>> {
        fs::create_dir_all(to)?;
        process::run(
            self.rsync()
                .args(["--recursive", "--times", "--compress", "--delete"])
                .arg(self.path(name))
                .arg(to.join("")),
        )?;
        Ok(())
    }

    /// Returns the name of a directory on the host for rsync, with a trailing slash.
    fn path(&self, name: &str) -> String {
        let slash = if name.is_empty() { "" } else { "/" };
        format!("{}:{LAB_DIRECTORY}/{name}{slash}", self.destination)
    }

    /// Runs a program of the lab directory at normal priority.
    fn run_benchmark(&self, program: &str, arguments: &[String]) -> Result<(), ProcessError> {
        let words = quote_all(arguments);
        let program = quote(program);
        let scope = self.scope(None);
        self.ssh(&format!("{scope} -- ./{program} {words}"), None)
    }

    /// Returns the command that starts a program in a control group with the limit of tasks. `name`
    /// is the name of its systemd scope, by default a new one.
    fn scope(&self, name: Option<&str>) -> String {
        let limit = self.task_limit;
        let name = name.map(|name| format!(" --unit={name}"));
        let name = name.unwrap_or_default();
        format!("systemd-run --quiet --scope --collect --property=TasksMax={limit}{name}")
    }

    /// Kills all processes in a systemd scope, and removes a directory in the lab directory.
    /// Neither has to exist.
    pub(super) fn remove_run(&self, scope: &str, directory: &str) -> Result<(), ProcessError> {
        let command = removal(scope, directory);
        self.ssh(&command, None)
    }

    /// Runs a local script. If the host has other purposes, the script has the lowest priority and
    /// a memory limit. `scope` is the name of its systemd scope, by default a new one. `variables`
    /// are assignments of environment variables.
    pub(super) fn run_script(
        &self,
        scope: Option<&str>,
        script: &str,
        arguments: &[String],
        variables: &[String],
    ) -> Result<(), ProcessError> {
        let input = File::open(process::workspace_root().join(script)).map_err(|source| {
            ProcessError::Start {
                command: script.to_owned(),
                source,
            }
        })?;
        let words = quote_all(arguments);
        let variables = quote_all(variables);
        let limits = self.shared.as_ref().map_or_else(
            || "--".to_owned(),
            |shared| {
                let memory_limit = &shared.memory_limit;
                format!("--property=MemoryMax={memory_limit} -- nice -n 19 ionice -c 3")
            },
        );
        let processors = quote(&self.processors);
        let scope = self.scope(scope);
        self.ssh(
            &format!(
                "{scope} {limits} env KILN_TEST_PROCESSORS={processors} {variables} \
                 bash -s -- {words}"
            ),
            Some(input),
        )
    }

    /// Runs a shell command in the lab directory.
    fn ssh(&self, command: &str, input: Option<File>) -> Result<(), ProcessError> {
        let mut ssh = self.ssh_command();
        ssh.arg(&self.destination)
            .arg(format!("cd {LAB_DIRECTORY} && {command}"));
        if let Some(input) = input {
            ssh.stdin(input);
        }
        process::run(&mut ssh)
    }

    /// Returns `ssh` with the options for this host.
    fn ssh_command(&self) -> Command {
        let mut ssh = Command::new("ssh");
        ssh.args(["-o", "BatchMode=yes"]);
        for option in &self.options {
            ssh.args(["-o", option]);
        }
        ssh
    }

    /// Returns `rsync`, which connects with the same command.
    fn rsync(&self) -> Command {
        let mut rsync = Command::new("rsync");
        rsync.args(["-e", &process::command_line(&self.ssh_command())]);
        rsync
    }
}

/// Returns the shell command that kills all processes in a systemd scope, and removes a directory.
///
/// After an interruption, a script can still start during the first removal. It then fails without
/// its directory, or the second round ends it.
fn removal(scope: &str, directory: &str) -> String {
    let directory = quote(directory);
    format!(
        "for _ in 1 2; do \
         {{ systemctl kill --signal=KILL {scope}; systemctl stop {scope}; }} 2>/dev/null; \
         rm -rf {directory}; done; [ ! -e {directory} ]"
    )
}

/// Quotes a word for the shell of the host.
fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// Quotes words for the shell of the host, and joins them.
fn quote_all(words: &[String]) -> String {
    let quoted: Vec<_> = words.iter().map(|word| quote(word)).collect();
    quoted.join(" ")
}

#[cfg(test)]
mod tests {
    use std::env;

    use super::*;

    #[test]
    fn a_shell_does_not_interpret_quoted_words() {
        let words = ["it's $HOME; `x`", "", "two words"].map(str::to_owned);
        let output = Command::new("sh")
            .args(["-c", &format!("printf '%s|' {}", quote_all(&words))])
            .output()
            .unwrap();
        assert_eq!(output.stdout, b"it's $HOME; `x`||two words|");
    }

    #[test]
    fn a_removal_succeeds_only_without_the_directory() {
        let root = env::temp_dir().join(format!("kiln-xtask-removal-{}", std::process::id()));
        fs::create_dir_all(root.join("run/inner")).unwrap();
        let remove = |directory| {
            let mut shell = Command::new("sh");
            shell.args(["-c", &removal("kiln-no-such.scope", directory)]);
            shell.current_dir(&root).stderr(Stdio::null());
            shell.status().unwrap().success()
        };
        // The second removal finds neither the scope nor the directory.
        assert!(remove("run") && !root.join("run").exists());
        assert!(remove("run"));
        assert!(!remove("."));
        fs::remove_dir_all(&root).unwrap();
    }
}
