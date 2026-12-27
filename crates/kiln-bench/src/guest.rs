//! Launcher for guests, which run until a measurement is complete.

use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command, Output, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::affinity::CpuPlan;
use crate::memory_group::MemoryGroup;
use crate::scoped_process::ScopedProcess;
use crate::scratch::{ScratchDirectory, ScratchError};
use crate::vmm::{Artifacts, GuestSize, Vmm};

/// The first line that `kiln-test-guest` writes.
const BOOT_MARKER: &str = "KILN-GUEST-BOOTED";

/// The time limit for a boot.
const BOOT_TIMEOUT: Duration = Duration::from_secs(20);

/// The error of a launch.
#[derive(Debug, Error)]
pub(crate) enum BootError {
    /// The VMM could not be prepared or started.
    #[error("cannot start {}: {source}", vmm.name())]
    Start {
        /// The VMM.
        vmm: Vmm,
        /// The cause.
        source: io::Error,
    },
    /// The directory for the files of the VMM could not be created.
    #[error(transparent)]
    Scratch(#[from] ScratchError),
    /// The guest did not write the marker.
    #[error("the guest of {} did not boot: {reason}; last console output:\n{console}", vmm.name())]
    NoMarker {
        /// The VMM.
        vmm: Vmm,
        /// The reason: the VMM ended, or the time limit expired.
        reason: &'static str,
        /// The last lines of the console.
        console: String,
    },
    /// A thread of the harness panicked.
    #[error("a thread that launches a guest panicked")]
    Panicked,
}

/// A launcher for VMMs on their CPUs.
#[derive(Debug)]
pub(crate) struct Launcher {
    /// The programs and guest files.
    artifacts: Artifacts,
    /// The CPUs.
    cpus: CpuPlan,
    /// The parent of scratch directories. It is on a disk instead of a tmpfs, because the snapshots
    /// must be.
    scratch_parent: PathBuf,
}

impl Launcher {
    /// Returns a launcher for these files and CPUs.
    pub(crate) fn new(artifacts: Artifacts, cpus: CpuPlan, scratch_parent: PathBuf) -> Self {
        Self {
            artifacts,
            cpus,
            scratch_parent,
        }
    }

    /// Returns the programs and guest files.
    pub(crate) fn artifacts(&self) -> &Artifacts {
        &self.artifacts
    }

    /// Returns the parent of scratch directories.
    pub(crate) fn scratch_parent(&self) -> &Path {
        &self.scratch_parent
    }

    /// Boots a guest, and waits for its marker.
    pub(crate) fn boot(&self, vmm: Vmm, size: GuestSize) -> Result<RunningGuest, BootError> {
        self.boot_with(vmm, size, |command, _| command)
    }

    /// Like [`Self::boot`], with the VMM in `group`, which must outlive the guest.
    pub(crate) fn boot_in(
        &self,
        group: &MemoryGroup,
        vmm: Vmm,
        size: GuestSize,
    ) -> Result<RunningGuest, BootError> {
        self.boot_with(vmm, size, |command, _| group.joining(&command))
    }

    /// Boots a guest with the command of the VMM after a modification by `adapt`, which also
    /// receives the scratch directory.
    pub(crate) fn boot_with(
        &self,
        vmm: Vmm,
        size: GuestSize,
        adapt: impl FnOnce(Command, &Path) -> Command,
    ) -> Result<RunningGuest, BootError> {
        let failed = |source| BootError::Start { vmm, source };
        let scratch = ScratchDirectory::create(&self.scratch_parent)?;
        let command = self
            .artifacts
            .boot_command(vmm, size, scratch.path())
            .map_err(failed)?;
        let mut command = adapt(command, scratch.path());
        command.stdout(Stdio::piped());

        let started = Instant::now();
        let mut process = self.start(command).map_err(failed)?;
        let console = process.take_stdout().ok_or_else(|| {
            failed(io::Error::other(
                "the standard output is not a pipe to the harness",
            ))
        })?;
        let boot_time = wait_for_marker(vmm, console)?.duration_since(started);
        Ok(RunningGuest {
            process,
            boot_time,
            scratch,
        })
    }

    /// Starts a VMM without a guest, with its API on `socket`. `adapt` modifies the command.
    pub(crate) fn serve(
        &self,
        vmm: Vmm,
        socket: &Path,
        adapt: impl FnOnce(Command) -> Command,
    ) -> io::Result<ScopedProcess> {
        let mut command = adapt(self.artifacts.server_command(vmm, socket));
        command.stdout(Stdio::null());
        self.start(command)
    }

    /// Starts the file server of Cloud Hypervisor for a directory, on the CPUs of the VMMs.
    pub(crate) fn start_file_server(
        &self,
        directory: &Path,
        socket: &Path,
    ) -> io::Result<ScopedProcess> {
        let mut command = self.artifacts.file_server_command(directory, socket);
        command.stdout(Stdio::null());
        self.start(command)
    }

    /// Starts another program on the CPU of the harness.
    pub(crate) fn start_beside(&self, command: &mut Command) -> io::Result<ScopedProcess> {
        self.cpus
            .start_on_harness_cpu(|| ScopedProcess::start(command))
    }

    /// Runs a command that operates on a guest, on the CPUs of the VMMs, until it exits.
    pub(crate) fn run_beside_guest(&self, command: &mut Command) -> io::Result<Output> {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        self.cpus
            .start_on_vmm_cpus(|| command.spawn())?
            .wait_with_output()
    }

    /// Starts the command of a VMM on the CPUs of the VMMs.
    fn start(&self, mut command: Command) -> io::Result<ScopedProcess> {
        command.stdin(Stdio::null()).stderr(Stdio::null());
        self.cpus
            .start_on_vmm_cpus(|| ScopedProcess::start(&mut command))
    }
}

/// Reads a console up to the marker, and returns the time of the marker.
fn wait_for_marker(vmm: Vmm, console: ChildStdout) -> Result<Instant, BootError> {
    let (sender, lines) = mpsc::channel();
    // The thread ends with the VMM, which closes the console.
    thread::spawn(move || {
        for line in BufReader::new(console).split(b'\n').map_while(Result::ok) {
            let read = Instant::now();
            if sender
                .send((read, String::from_utf8_lossy(&line).into_owned()))
                .is_err()
            {
                return;
            }
        }
    });

    let deadline = Instant::now() + BOOT_TIMEOUT;
    let mut console = Vec::new();
    let reason = loop {
        match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok((read, line)) if line.contains(BOOT_MARKER) => return Ok(read),
            Ok((_, line)) => console.push(line),
            Err(RecvTimeoutError::Timeout) => break "the time limit expired",
            Err(RecvTimeoutError::Disconnected) => break "the VMM ended",
        }
    };
    let last_lines = console.split_off(console.len().saturating_sub(10));
    Err(BootError::NoMarker {
        vmm,
        reason,
        console: last_lines.join("\n"),
    })
}

/// A booted guest, which runs until it is dropped.
pub(crate) struct RunningGuest {
    /// The process of the VMM. It is dropped, and therefore killed, before its files are removed.
    process: ScopedProcess,
    /// The boot time.
    boot_time: Duration,
    /// The scratch directory of the VMM.
    scratch: ScratchDirectory,
}

impl RunningGuest {
    /// Returns the time from the start of the VMM to the marker.
    pub(crate) fn boot_time(&self) -> Duration {
        self.boot_time
    }

    /// Returns the scratch directory of the VMM.
    pub(crate) fn scratch_directory(&self) -> &Path {
        self.scratch.path()
    }

    /// Returns the directory of the VMM under `/proc`.
    pub(crate) fn process_directory(&self) -> PathBuf {
        PathBuf::from(format!("/proc/{}", self.process.id()))
    }
}
