//! Seccomp filters, Landlock rules and capabilities for each kind of thread.
//!
//! Three mechanisms of the kernel limit what a guest can do with a compromised thread:
//!
//! - **A seccomp filter** allows only the system calls that the thread needs. Any other call kills
//!   the process with `SIGSYS`, and the kernel log records its number.
//! - **Landlock rules** restrict access to paths, which a filter cannot see. A denied access fails
//!   with `EACCES`.
//! - **Capabilities** are dropped, except those that the thread needs. This only matters for a
//!   process that runs as root.
//!
//! This crate contains the rules of all threads, so that they can be audited in one place. The
//! rules cannot be disabled, so every test that starts a confined thread also tests its rules.
//!
//! The C library issues some of the system calls. The rules therefore match one C library, musl,
//! which is linked into every Kiln binary.
#![deny(unsafe_code)]
#![cfg(target_os = "linux")]

// Fuzz targets and proofs are an exception, because libFuzzer and Kani require glibc. They apply no
// filter.
#[cfg(not(any(target_env = "musl", fuzzing, kani)))]
compile_error!(
    "Kiln supports only musl, because its seccomp filters match the system calls of musl. \
     Build it for x86_64-unknown-linux-musl or aarch64-unknown-linux-musl."
);

mod capabilities;
mod paths;
mod system_calls;
#[expect(
    unsafe_code,
    reason = "no safe library passes system calls to another process"
)]
mod trapped_calls;

use std::io::{self, ErrorKind};
use std::os::fd::BorrowedFd;
use std::path::{Path, PathBuf};

use landlock::{PathFdError, RulesetError};
use seccompiler::BpfProgram;
use thiserror::Error;

pub use paths::{FileAccess, PathRulesSupport, Removal, path_rules_support};
pub use trapped_calls::{TrapListener, TrappedCall};

use paths::{Connections, PathRules};

/// The kind of a thread, which determines its rules.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThreadKind {
    /// Runs a vCPU, and emulates device registers.
    Vcpu,
    /// Runs a vCPU of a VM that has PCI devices of the host, or can receive them while it runs.
    /// This kind also accesses those registers of the devices that the guest cannot access
    /// directly.
    PassthroughVcpu,
    /// Processes the queues of devices.
    Worker,
    /// A worker for a device with a part in another process, such as a vhost-user back end or a
    /// disk server. It passes files over a connected Unix socket, or receives them.
    DeviceClient,
    /// Loads boot images while the guest already runs, and writes snapshots.
    Loader,
    /// Loads the memory of a restored guest while the guest runs.
    Pager,
    /// Handles events of the VM, serves the API, and tears the VM down.
    Control,
    /// The control thread of a VM with hotplug. It also creates the threads of new devices, from
    /// files that a client has opened. A new thread inherits the filter of its creator, so this
    /// kind has the permissions of a worker too.
    HotplugControl,
    /// The control thread of a forkable VM. All threads of a forked process inherit the filter of
    /// the thread that called `fork`. This kind therefore has the permissions of every other thread
    /// of a VM, including [`Self::HotplugControl`], and those for creating a VM. It can neither
    /// open files nor start programs.
    ForkingControl,
    /// The only thread of a process that creates the `io_uring` instances of a confined VM, and
    /// connects to the disk servers of its new disks. It restricts each instance to the files of
    /// one disk, and connects only to sockets in directories that a client has passed.
    RingServer,
    /// Forwards data between remote clients and a VM, in a process without a guest.
    Gateway,
    /// The only thread of a process that serves a shared directory. It opens, changes and removes
    /// files. It can also fork, to serve the child of a forked VM.
    FileServer,
    /// The only thread of a process that starts the file servers of the shared directories that are
    /// added to a running VM. It serves only directories that a client has opened. It has no path
    /// rules, because its file servers would inherit them, and could not extend them.
    FileServerStarter,
    /// The only thread of a process that sends trace spans to a collector, without a guest.
    TraceExporter,
    /// The threads of a process that converts a container image to a disk, without a guest. It
    /// accesses only files that are already open.
    ImageConverter,
    /// The threads of a process that downloads a container image, without a guest. It resolves
    /// names of hosts, connects to any TCP port, and writes to files that are already open. The
    /// filter allows it to open files for reading, and the path rules decide which ones.
    ImageDownloader,
}

/// Error of a thread that could not be confined.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ConfinementError {
    /// The system call rules are too long for the jumps of a filter program.
    #[error("the system call rules are too long for a filter")]
    TooLong,
    /// The kernel rejected the filter.
    #[error("the host does not support seccomp filters: {0}")]
    Filter(#[from] seccompiler::Error),
    /// The kernel rejected a filter that passes system calls to another process.
    #[error("the host cannot pass system calls to another process: {0}")]
    Listener(#[source] io::Error),
    /// The kernel rejected the change of the capabilities.
    #[error("the host does not allow Kiln to drop its capabilities: {0}")]
    Capabilities(#[source] io::Error),
    /// The kernel rejected the Landlock rules.
    #[error("the host rejected the Landlock rules: {0}")]
    PathRules(#[from] RulesetError),
    /// The directory of a rule could not be opened.
    #[error("cannot open the directory {}: {source}", path.display())]
    Directory {
        /// The directory.
        path: PathBuf,
        /// The cause.
        source: PathFdError,
    },
    /// The process has reached its limit of open files.
    #[error("the process cannot open another file: {0}")]
    Exhausted(#[source] io::Error),
}

impl From<ConfinementError> for io::Error {
    fn from(error: ConfinementError) -> Self {
        Self::other(error)
    }
}

/// Whether a thread can connect to Unix sockets of the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HostSockets {
    /// The filter allows neither `socket` nor `connect`, unless the kind of thread needs them.
    Denied,
    /// The thread can connect to every socket that the user of the process can access.
    Allowed,
}

/// Whether a thread can request an `io_uring`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NewRings {
    /// The filter kills the process.
    Denied,
    /// The filter passes the system call to a [`TrapListener`].
    Trapped,
}

/// The seccomp filter, the Landlock rules and the capabilities of a thread.
#[derive(Debug)]
pub struct Confinement {
    /// The kind of the thread.
    kind: ThreadKind,
    /// Whether the thread can connect to Unix sockets of the host.
    host_sockets: HostSockets,
    /// The BPF program that the kernel runs at each system call.
    filter: BpfProgram,
    /// The Landlock rules, except for a [`ThreadKind::FileServerStarter`].
    path_rules: Option<PathRules>,
}

impl Confinement {
    /// Returns the rules for a kind of thread. They deny access to all paths, except for a
    /// [`ThreadKind::FileServerStarter`].
    ///
    /// # Errors
    ///
    /// Fails if the rules are invalid, or the process has too many open files.
    pub fn new(kind: ThreadKind) -> Result<Self, ConfinementError> {
        Self::with(kind, HostSockets::Denied)
    }

    /// Like [`Self::new`], but the thread can also connect to Unix sockets of the host, such as
    /// those of `vsock.host_ports`. The rules cannot restrict the paths of these sockets, so only
    /// threads that have a socket to connect to may have this permission.
    ///
    /// # Errors
    ///
    /// Fails under the same conditions as [`Self::new`].
    pub fn with_host_sockets(kind: ThreadKind) -> Result<Self, ConfinementError> {
        Self::with(kind, HostSockets::Allowed)
    }

    /// Returns the rules for a kind of thread with or without connections to sockets of the host.
    fn with(kind: ThreadKind, host_sockets: HostSockets) -> Result<Self, ConfinementError> {
        let connections = match kind {
            ThreadKind::FileServerStarter => None,
            ThreadKind::ImageDownloader => Some(Connections::AnyPort),
            _ => Some(Connections::None),
        };
        Ok(Self {
            kind,
            host_sockets,
            filter: system_calls::filter(kind, host_sockets, NewRings::Denied)?,
            path_rules: connections.map(PathRules::new).transpose()?,
        })
    }

    /// Allows the thread to remove entries from a directory and its subdirectories. The filter of
    /// the thread must allow the system call too.
    ///
    /// # Errors
    ///
    /// Fails if the directory cannot be opened.
    pub fn allow_removal(
        mut self,
        removal: Removal,
        directory: &Path,
    ) -> Result<Self, ConfinementError> {
        let rules = self.path_rules;
        self.path_rules = rules
            .map(|rules| rules.allow_removal(removal, directory))
            .transpose()?;
        Ok(self)
    }

    /// Allows the thread to access the files in a directory and its subdirectories. The filter of
    /// the thread must allow the system calls too.
    ///
    /// # Errors
    ///
    /// Fails if the kernel rejects the rule.
    pub fn allow_files(
        mut self,
        access: FileAccess,
        directory: BorrowedFd<'_>,
    ) -> Result<Self, ConfinementError> {
        let rules = self.path_rules;
        self.path_rules = rules
            .map(|rules| rules.allow_files(access, directory))
            .transpose()?;
        Ok(self)
    }

    /// Allows the thread to connect to a TCP port of any host. The filter of the thread must allow
    /// the system calls too.
    ///
    /// # Errors
    ///
    /// Fails if the kernel rejects the rule.
    pub fn allow_connections(mut self, port: u16) -> Result<Self, ConfinementError> {
        let rules = self.path_rules;
        self.path_rules = rules
            .map(|rules| rules.allow_connections(port))
            .transpose()?;
        Ok(self)
    }

    /// Confines the calling thread permanently. On a host without Landlock, only the filter
    /// applies.
    ///
    /// # Errors
    ///
    /// Fails if the kernel rejects the filter or the rules.
    pub fn apply(&self) -> Result<(), ConfinementError> {
        self.apply_all_but_filter()?;
        if cfg!(fuzzing) {
            // Fuzz targets are linked with glibc, which issues other system calls.
            return Ok(());
        }
        Ok(seccompiler::apply_filter(&self.filter)?)
    }

    /// Applies the Landlock rules, and drops the capabilities. This must precede the filter, which
    /// denies the necessary system calls.
    fn apply_all_but_filter(&self) -> Result<(), ConfinementError> {
        if let Some(rules) = &self.path_rules {
            rules.apply()?;
        }
        capabilities::drop_unneeded(self.kind, self.host_sockets)
            .map_err(ConfinementError::Capabilities)
    }

    /// Like [`Self::apply`], but the filter passes each call of `io_uring_setup` to the returned
    /// listener. The thread, its later threads and forked processes then wait for an answer.
    /// Whoever has the listener can permit any arguments of the call, so the thread must not keep
    /// it.
    ///
    /// Returns `None` if the thread already has a filter with a listener, for example that of a
    /// container. The process is then killed if it calls `io_uring_setup`.
    ///
    /// # Errors
    ///
    /// Fails under the same conditions as [`Self::apply`].
    pub fn apply_with_trapped_rings(&self) -> Result<Option<TrapListener>, ConfinementError> {
        let filter = system_calls::filter(self.kind, self.host_sockets, NewRings::Trapped)?;
        self.apply_all_but_filter()?;
        match TrapListener::install(&filter) {
            Ok(listener) => Ok(Some(listener)),
            Err(error) if error.kind() == ErrorKind::ResourceBusy => {
                seccompiler::apply_filter(&self.filter)?;
                Ok(None)
            }
            Err(error) => Err(ConfinementError::Listener(error)),
        }
    }
}
