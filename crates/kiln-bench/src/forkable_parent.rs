//! A running VM of Kiln to fork.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use thiserror::Error;

use crate::guest::{BootError, Launcher, RunningGuest};
use crate::http::ApiError;
use crate::memory_group::{MemoryGroup, MemoryGroupError};
use crate::scratch::ScratchError;
use crate::vmm::{GuestSize, Vmm};
use crate::vsock::CommandServer;

/// The name of the VM.
pub(crate) const PARENT: &str = "parent";

/// The command with which the parent's guest uses 200 MiB of its memory. The cost of a fork depends
/// on the memory in use, because the fork copies its page tables.
const USE_MEMORY: &str = "dd if=/dev/zero of=/tmp/used bs=1M count=200";

/// The time limit for a response of a guest.
pub(crate) const GUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// The error of a measurement.
#[derive(Debug, Error)]
pub(crate) enum ForkError {
    /// The parent did not boot.
    #[error(transparent)]
    Boot(#[from] BootError),
    /// Kernel tracing is not available.
    #[error("cannot trace the host kernel: {0}")]
    Trace(#[source] io::Error),
    /// The files of a child could not be created.
    #[error("cannot create the files of a child: {0}")]
    Files(#[source] io::Error),
    /// The directory for the files could not be created.
    #[error(transparent)]
    Scratch(#[from] ScratchError),
    /// The VM refused a request.
    #[error(transparent)]
    Api(#[from] ApiError),
    /// The response to a fork request does not contain the process of the child.
    #[error("the fork response contains no process: {0}")]
    NoProcess(String),
    /// The trace does not contain the expected events.
    #[error("the trace contains no VM entry of `{child}`")]
    Incomplete {
        /// The child.
        child: String,
    },
    /// A command of Kiln failed.
    #[error("`kiln {command}` failed: {source}")]
    Command {
        /// The command.
        command: &'static str,
        /// The cause.
        source: io::Error,
    },
    /// A guest did not answer.
    #[error("the connection to the guest of `{vm}` failed: {source}")]
    Guest {
        /// The VM.
        vm: String,
        /// The cause.
        source: io::Error,
    },
    /// The host memory could not be read.
    #[error(transparent)]
    Group(#[from] MemoryGroupError),
    /// The memory of a child could not be read.
    #[error("{}: {source}", path.display())]
    Memory {
        /// The path of the memory map.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
}

/// The memory use of the parent's guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MemoryUse {
    /// The guest has only booted.
    Idle,
    /// The guest has a file of 200 MiB in memory.
    Loaded,
}

/// A VM to fork.
pub(crate) struct Parent<'a> {
    /// The launcher for commands.
    pub(crate) launcher: &'a Launcher,
    /// The guest.
    guest: RunningGuest,
    /// The control group of the parent and its children. It is dropped last, after they have ended.
    pub(crate) group: MemoryGroup,
}

impl<'a> Parent<'a> {
    /// Boots a guest with fork support, and waits until it has answered once.
    pub(crate) fn boot(
        launcher: &'a Launcher,
        size: GuestSize,
        memory_use: MemoryUse,
    ) -> Result<Self, ForkError> {
        let group = MemoryGroup::create()?;
        let mut socket = PathBuf::new();
        let guest = launcher.boot_with(Vmm::Kiln, size, |mut command, scratch| {
            socket = scratch.join("vsock.sock");
            command
                .args(["--name", PARENT, "--set", "lifecycle.forkable=true"])
                .arg("--vsock")
                .arg(format!("cid=3,socket={}", socket.display()));
            group.joining(&command)
        })?;
        let server = CommandServer {
            vmm: Vmm::Kiln,
            socket,
        };
        server
            .wait(GUEST_TIMEOUT)
            .and_then(|()| match memory_use {
                MemoryUse::Idle => Ok(()),
                MemoryUse::Loaded => server.run(USE_MEMORY, GUEST_TIMEOUT).map(drop),
            })
            .map_err(|source| ForkError::Guest {
                vm: PARENT.to_owned(),
                source,
            })?;
        Ok(Self {
            launcher,
            guest,
            group,
        })
    }

    /// Runs a command of Kiln on the CPUs of the VMMs, and returns its output.
    pub(crate) fn kiln(
        &self,
        name: &'static str,
        arguments: &[&str],
    ) -> Result<Vec<u8>, ForkError> {
        let program = self.launcher.artifacts().program(Vmm::Kiln);
        let mut command = Command::new(program);
        command
            .env("XDG_RUNTIME_DIR", self.runtime_directory())
            .arg(name)
            .args(arguments);
        self.launcher
            .run_beside_guest(&mut command)
            .and_then(output_of_success)
            .map_err(|source| ForkError::Command {
                command: name,
                source,
            })
    }

    /// Returns the runtime directory, in which commands find VMs.
    pub(crate) fn runtime_directory(&self) -> &Path {
        self.guest.scratch_directory()
    }
}

/// Returns the output of a command, or its error output if it failed.
fn output_of_success(output: Output) -> io::Result<Vec<u8>> {
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ))
    }
}
