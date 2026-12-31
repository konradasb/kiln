//! Snapshot operations of each VMM.

use std::fs::{File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use serde_json::{Value, json};

use super::{ControlError, ControlledVmm, KILN_VM};
use crate::vmm::Vmm;

/// A completed snapshot.
#[derive(Debug)]
pub(crate) struct TakenSnapshot {
    /// The ID of the snapshot, if the VMM assigns one. An incremental snapshot refers to its parent
    /// by this ID.
    id: Option<String>,
}

/// The destination of a snapshot, and its parent.
#[derive(Debug)]
pub(crate) struct SnapshotTarget<'a> {
    /// The directory.
    directory: &'a Path,
    /// The parent, for an incremental snapshot.
    parent: Option<&'a TakenSnapshot>,
    /// The open files, if the VMM does not open them itself.
    files: Vec<File>,
}

impl ControlledVmm<'_> {
    /// Prepares a snapshot of a running guest in `directory`. An incremental snapshot requires a
    /// guest that was created with change tracking.
    ///
    /// The process of Kiln cannot open files, so the client opens them. The client of Kiln also
    /// syncs the directory at this point, and so does this method.
    pub(crate) fn prepare_snapshot<'a>(
        &self,
        directory: &'a Path,
        parent: Option<&'a TakenSnapshot>,
    ) -> Result<SnapshotTarget<'a>, ControlError> {
        let mut names = Vec::new();
        if self.vmm == Vmm::Kiln {
            names.extend(["state", "memory"]);
            names.extend(parent.map(|_| "changed-pages"));
        }
        let files = names.iter().map(|name| new_file(&directory.join(name)));
        let files: Vec<_> = files.collect::<Result<_, _>>()?;
        if !files.is_empty() {
            let synced =
                File::open(directory).and_then(|directory| kiln_file_sync::sync_all(&directory));
            synced.map_err(ControlError::SnapshotFile)?;
        }
        Ok(SnapshotTarget {
            directory,
            parent,
            files,
        })
    }

    /// Creates a snapshot of a paused guest.
    pub(crate) fn snapshot(
        &self,
        target: &SnapshotTarget<'_>,
    ) -> Result<TakenSnapshot, ControlError> {
        match (self.vmm, target.parent) {
            (Vmm::Kiln, _) => return self.snapshot_in_kiln(target),
            (Vmm::Firecracker, None) => self.snapshot_in_firecracker(target.directory, "Full"),
            (Vmm::Firecracker, Some(_)) => self.snapshot_in_firecracker(target.directory, "Diff"),
            (Vmm::CloudHypervisor, None) => self.put(
                "/api/v1/vm.snapshot",
                &json!({ "destination_url": file_url(target.directory) }),
            ),
            (Vmm::CloudHypervisor, Some(_)) => Err(ControlError::NoIncrementalSnapshots),
        }?;
        Ok(TakenSnapshot { id: None })
    }

    /// Creates a snapshot of a running guest, which runs again afterwards. Kiln pauses the guest
    /// itself. For the other VMMs, this method does.
    pub(crate) fn snapshot_running_guest(
        &self,
        target: &SnapshotTarget<'_>,
    ) -> Result<(), ControlError> {
        if self.vmm == Vmm::Kiln {
            return self.snapshot(target).map(drop);
        }
        self.pause()?;
        self.snapshot(target)?;
        self.resume()
    }

    /// Requests a snapshot from Kiln, into the files of `target`.
    fn snapshot_in_kiln(&self, target: &SnapshotTarget<'_>) -> Result<TakenSnapshot, ControlError> {
        let mut body = json!({ "state": { "fd": 0 }, "memory": { "fd": 1 } });
        if let Some(parent) = target.parent {
            body["incremental"] = json!({ "parent": parent.id, "changed_pages": { "fd": 2 } });
        }
        let path = format!("/v1/vms/{KILN_VM}/snapshots");
        let answer = self
            .api
            .request_with_files("POST", &path, &body, &target.files);
        let answer = answer.map_err(|source| ControlError::Api {
            vmm: self.vmm,
            source,
        })?;
        let snapshot: Value = serde_json::from_str(&answer).unwrap_or_default();
        Ok(TakenSnapshot {
            id: snapshot["id"].as_str().map(str::to_owned),
        })
    }

    /// Requests a snapshot of this type from Firecracker.
    fn snapshot_in_firecracker(&self, directory: &Path, kind: &str) -> Result<(), ControlError> {
        self.put(
            "/snapshot/create",
            &json!({
                "snapshot_type": kind,
                "snapshot_path": directory.join("state"),
                "mem_file_path": directory.join("memory"),
            }),
        )
    }

    /// Restores the snapshot in `directory` once before the measurement. If the VMM supports
    /// working sets, the working set is recorded, as recommended for a snapshot that is restored
    /// often.
    pub(crate) fn rehearse(
        &self,
        directory: &Path,
        snapshot: &TakenSnapshot,
    ) -> Result<(), ControlError> {
        self.restore(directory)?;
        self.wait_for_guest()?;
        if self.vmm != Vmm::Kiln {
            return Ok(());
        }
        let file = new_file(&directory.join("working-set"))?;
        let path = format!("/v1/vms/{KILN_VM}/working-set");
        let body = json!({ "snapshot": snapshot.id, "file": { "fd": 0 } });
        let answer = self.api.request_with_files("POST", &path, &body, &[file]);
        answer.map(drop).map_err(|source| ControlError::Api {
            vmm: self.vmm,
            source,
        })
    }

    /// Restores the snapshot in `directory` and starts the guest. The memory is a private mapping
    /// of the snapshot file, which is the fastest method of each VMM.
    pub(crate) fn restore(&self, directory: &Path) -> Result<(), ControlError> {
        self.restore_with(directory, None)
    }

    /// Like [`Self::restore`], with changed resources of the host: `overrides` of Kiln, or
    /// `vsock_override` of Firecracker. The request of Cloud Hypervisor has no such field.
    pub(super) fn restore_with(
        &self,
        directory: &Path,
        changed: Option<Value>,
    ) -> Result<(), ControlError> {
        match self.vmm {
            Vmm::Kiln => {
                let mut snapshot = json!({ "path": directory });
                if let Some(changed) = changed {
                    snapshot["overrides"] = changed;
                }
                let body = json!({ "snapshot": snapshot, "start": true });
                self.request("POST", "/v1/vms", Some(&body))
            }
            Vmm::Firecracker => {
                let mut body = json!({
                    "snapshot_path": directory.join("state"),
                    "mem_backend": {
                        "backend_type": "File",
                        "backend_path": directory.join("memory"),
                    },
                    "resume_vm": true,
                });
                if let Some(changed) = changed {
                    body["vsock_override"] = changed;
                }
                self.put("/snapshot/load", &body)
            }
            Vmm::CloudHypervisor => self.put(
                "/api/v1/vm.restore",
                &json!({
                    "source_url": file_url(directory),
                    "memory_restore_mode": "CopyOnWrite",
                    "resume": true,
                }),
            ),
        }
    }
}

/// Creates a file for Kiln to write to.
fn new_file(path: &Path) -> Result<File, ControlError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    options.open(path).map_err(ControlError::SnapshotFile)
}

/// Returns the URL of a directory for Cloud Hypervisor.
fn file_url(directory: &Path) -> String {
    format!("file://{}", directory.display())
}
