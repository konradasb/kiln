//! The steps that jail this process, and the execution of the program in the jail.

use std::convert::Infallible;
use std::ffi::CString;
use std::fs::File;

use nix::fcntl::AtFlags;
use nix::unistd::execveat;

use crate::pci_devices::PciDevices;
use crate::{Jail, JailError, inherited_files, namespaces, privileges, root_directory};

/// This program.
const OWN_PROGRAM: &str = "/proc/self/exe";

/// Jails this process, and executes this program again.
pub(crate) fn execute(
    jail: &Jail,
    arguments: &[CString],
    environment: &[CString],
) -> Result<Infallible, JailError> {
    if !rustix::process::geteuid().is_root() {
        return Err(JailError::NotRoot);
    }
    // The program and the device nodes of the host are not accessible from within the jail.
    let program = File::open(OWN_PROGRAM).map_err(JailError::execution)?;
    let devices = root_directory::host_devices();
    let pci_devices = PciDevices::find(&jail.pci_devices)?;
    if let Some(control_group) = &jail.control_group {
        control_group.join()?;
    }
    namespaces::enter(&jail.network)?;
    root_directory::enter(&jail.root)?;
    // From here on, no path leads out of the jail, whatever the directory contains.
    root_directory::fill(&devices, &jail.writable_directory, jail.user)?;
    root_directory::mount_processes()?;
    pci_devices.add(jail.user)?;
    inherited_files::close_on_execution()?;
    privileges::limit(jail.limits)?;
    if !jail.pci_devices.is_empty() {
        privileges::allow_locked_memory()?;
    }
    privileges::drop_all(jail.user)?;
    execveat(
        &program,
        c"",
        arguments,
        environment,
        AtFlags::AT_EMPTY_PATH,
    )
    .map_err(|error| JailError::execution(error.into()))
}

#[cfg(test)]
mod tests {
    use kiln_test_files::unused_path;

    use super::*;
    use crate::{JailNetwork, JailUser, ProcessLimits};

    #[test]
    fn only_root_can_make_a_jail() {
        if rustix::process::geteuid().is_root() {
            return;
        }
        let jail = Jail {
            root: unused_path("jail"),
            writable_directory: "/run".into(),
            user: JailUser {
                user_id: 1000,
                group_id: 1000,
            },
            network: JailNetwork::Empty,
            control_group: None,
            limits: ProcessLimits {
                open_files: 100,
                file_size: None,
            },
            pci_devices: Vec::new(),
        };
        let error = execute(&jail, &[], &[]).unwrap_err();
        assert!(matches!(error, JailError::NotRoot), "{error}");
    }
}
