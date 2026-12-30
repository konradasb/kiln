//! Jail for a VM process: namespaces, control group, root directory and user.
//!
//! A guest that escapes its VM has the privileges of the VM process. A jail reduces these: the
//! process sees only the files that its VM needs, has its own network, runs as an unprivileged
//! user, and cannot regain privileges.
//!
//! The process jails itself and then executes the same program again. It therefore keeps the
//! process ID that the caller knows, and nothing that it had in memory as root remains.
#![cfg(any(target_os = "linux", target_os = "macos"))]

#[cfg_attr(
    not(target_os = "linux"),
    expect(dead_code, reason = "only a jail joins its control group")
)]
mod control_group;
mod error;
#[cfg_attr(not(target_os = "linux"), path = "execution/absent.rs")]
mod execution;
#[cfg(target_os = "linux")]
mod inherited_files;
#[cfg(target_os = "linux")]
mod namespaces;
#[cfg(target_os = "linux")]
mod pci_devices;
#[cfg(target_os = "linux")]
mod privileges;
#[cfg(target_os = "linux")]
mod root_directory;

use std::convert::Infallible;
use std::ffi::CString;
use std::path::PathBuf;

use kiln_units::{ByteSize, PciAddress};

pub use control_group::{ControlGroup, ControlGroupLimit, InvalidControlGroup};
pub use error::JailError;

/// The settings of a jail.
#[derive(Clone, Debug)]
pub struct Jail {
    /// The directory that becomes the root. Existing files in it stay as they are, except for
    /// outdated device nodes.
    pub root: PathBuf,
    /// A directory in the jail that the user can write to. It is created if it is missing.
    pub writable_directory: PathBuf,
    /// The user that the process runs as.
    pub user: JailUser,
    /// The network of the process.
    pub network: JailNetwork,
    /// The control group of the process, or `None` for that of the caller.
    pub control_group: Option<ControlGroup>,
    /// The resource limits of the process.
    pub limits: ProcessLimits,
    /// The PCI devices of the host that the VM can use. The process can then lock any amount of
    /// memory, which a device requires.
    pub pci_devices: Vec<PciAddress>,
}

/// The user of a jailed process. Each VM should have its own user, because processes of the same
/// user can access each other.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JailUser {
    /// The user ID.
    pub user_id: u32,
    /// The group ID. The process has no supplementary groups.
    pub group_id: u32,
}

/// The network of a jailed process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JailNetwork {
    /// A new network namespace without interfaces.
    Empty,
    /// The existing network namespace at this path.
    Namespace(PathBuf),
}

/// Resource limits of a jailed process. Core dumps are always disabled, because they would contain
/// guest memory.
#[derive(Clone, Copy, Debug)]
pub struct ProcessLimits {
    /// The maximum number of open files.
    pub open_files: u64,
    /// The maximum size of the files that the process writes, or `None` for no limit.
    pub file_size: Option<ByteSize>,
}

impl Jail {
    /// Jails this process, and executes this program again with `arguments`, the first of which is
    /// the program name. The new program has only the variables in `environment`, each in the form
    /// `NAME=value`.
    ///
    /// # Errors
    ///
    /// Returns only on failure. The process may then be partly jailed, and must exit.
    pub fn execute(
        &self,
        arguments: &[CString],
        environment: &[CString],
    ) -> Result<Infallible, JailError> {
        execution::execute(self, arguments, environment)
    }
}
