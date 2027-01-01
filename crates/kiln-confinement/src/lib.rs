//! Confinement of the threads of a VMM to what each of them needs.
//!
//! A guest that exploits a bug executes its own code in a thread of the VMM. The operating system
//! then limits what this code can do. The means depend on the system, so each has a module with a
//! type `Confinement`:
//!
//! - **Linux** confines each thread, with a seccomp filter, Landlock rules and capabilities.
//! - **macOS** confines the whole process, with a sandbox profile.
//!
//! This crate contains the rules of all threads, so that they can be audited in one place. The
//! rules cannot be disabled, so every test that starts a confined thread also tests its rules.
#![deny(unsafe_code)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

#[expect(unsafe_code, reason = "the variables are memory of the C library")]
mod environment;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

pub use environment::forget_unneeded_variables;
#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
pub use macos::*;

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
    /// files.
    FileServer,
    /// A file server of a forkable VM. It can also fork, to serve the child of a forked VM.
    ForkingFileServer,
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

/// The kind of directory entries that a thread may remove.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Removal {
    /// Files and sockets.
    Files,
    /// Empty directories.
    Directories,
}

/// The access of a thread to the files in a directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileAccess {
    /// Read files and list directories.
    ReadOnly,
    /// Read one file, which the rule names in place of a directory.
    SingleFile,
    /// Also change, create, rename and remove files. Only a privileged thread can also create
    /// device nodes.
    ReadWrite,
}

/// The degree to which a host enforces the Landlock rules.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathRulesSupport {
    /// The host enforces all rules.
    Full,
    /// The host has an older kernel, which enforces some rules.
    Partial,
    /// The host does not support Landlock.
    Missing,
}
