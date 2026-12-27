//! Several guests at the same time from one snapshot.
//!
//! The snapshot contains the path of the vsock socket on the host. Guests that run at the same time
//! need a socket each, for which every VMM has a different method.

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::{fs, io};

use serde_json::{Value, json};

use super::{ControlError, ControlledVmm, VSOCK_SOCKET};
use crate::vmm::Vmm;

/// The file of a snapshot of Cloud Hypervisor with the configuration of the guest.
const CONFIGURATION: &str = "config.json";

/// The files for one of several guests from a snapshot.
#[derive(Debug)]
pub(crate) struct SnapshotClone {
    /// The VMM.
    pub(crate) vmm: Vmm,
    /// The directory for the sockets of this guest.
    pub(crate) directory: PathBuf,
    /// The snapshot, or for Cloud Hypervisor a copy for this guest.
    snapshot: PathBuf,
}

impl SnapshotClone {
    /// Prepares a guest from `snapshot`, with its sockets in `directory`.
    ///
    /// Cloud Hypervisor reads the path of the socket from the configuration in the snapshot. Each
    /// guest therefore gets a snapshot with its own configuration, and links to the other files.
    pub(crate) fn prepare(
        vmm: Vmm,
        snapshot: &Path,
        directory: PathBuf,
    ) -> Result<Self, ControlError> {
        let snapshot = if vmm == Vmm::CloudHypervisor {
            copy_with_socket(snapshot, &directory).map_err(ControlError::SnapshotFile)?
        } else {
            snapshot.to_owned()
        };
        Ok(Self {
            vmm,
            directory,
            snapshot,
        })
    }
}

impl ControlledVmm<'_> {
    /// Restores a snapshot as one of several guests, and starts the guest.
    pub(crate) fn restore_clone(&self, clone: &SnapshotClone) -> Result<(), ControlError> {
        let socket = clone.directory.join(VSOCK_SOCKET);
        let changed = match self.vmm {
            Vmm::Kiln => json!({ "vsock": { "socket": socket } }),
            Vmm::Firecracker => json!({ "uds_path": socket }),
            Vmm::CloudHypervisor => return self.restore(&clone.snapshot),
        };
        self.restore_with(&clone.snapshot, Some(changed))
    }
}

impl ControlledVmm<'_> {
    /// Restores the snapshot in the root directory of a jail of Kiln, and starts the guest. The
    /// root directory also contains the root disk.
    pub(crate) fn restore_in_jail(&self) -> Result<(), ControlError> {
        let disk = self.artifacts.root_filesystem().file_name();
        let disk = Path::new("/").join(disk.unwrap_or_default());
        let changed = json!({
            "disks": { "disk0": { "path": disk } },
            "vsock": { "socket": Path::new("/run").join(VSOCK_SOCKET) },
            "serial": { "output": "none" },
        });
        self.restore_with(Path::new("/"), Some(changed))
    }
}

/// Copies a snapshot of Cloud Hypervisor into `directory`, with a vsock socket there.
fn copy_with_socket(snapshot: &Path, directory: &Path) -> io::Result<PathBuf> {
    let copy = directory.join("snapshot");
    fs::create_dir(&copy)?;
    for file in fs::read_dir(snapshot)? {
        let file = file?;
        if file.file_name() != CONFIGURATION {
            symlink(file.path(), copy.join(file.file_name()))?;
        }
    }
    let mut configuration: Value =
        serde_json::from_slice(&fs::read(snapshot.join(CONFIGURATION))?)?;
    configuration["vsock"]["socket"] = json!(directory.join(VSOCK_SOCKET));
    fs::write(copy.join(CONFIGURATION), configuration.to_string())?;
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDirectory;

    #[test]
    fn a_clone_in_cloud_hypervisor_has_its_own_socket() {
        let scratch = ScratchDirectory::create(&std::env::temp_dir()).unwrap();
        let snapshot = scratch.create_subdirectory("original").unwrap();
        fs::write(snapshot.join("state.json"), "state").unwrap();
        let configuration = r#"{"vsock":{"cid":3,"socket":"/old"},"cpus":1}"#;
        fs::write(snapshot.join(CONFIGURATION), configuration).unwrap();
        let directory = scratch.create_subdirectory("clone").unwrap();
        let clone =
            SnapshotClone::prepare(Vmm::CloudHypervisor, &snapshot, directory.clone()).unwrap();
        let state = fs::read_to_string(clone.snapshot.join("state.json")).unwrap();
        assert_eq!(state, "state");
        let copied = fs::read(clone.snapshot.join(CONFIGURATION)).unwrap();
        let copied: Value = serde_json::from_slice(&copied).unwrap();
        let socket = directory.join(VSOCK_SOCKET);
        assert_eq!(
            copied,
            json!({ "vsock": { "cid": 3, "socket": socket }, "cpus": 1 })
        );
    }
}
