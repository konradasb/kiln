//! The record of a background VM on the disk.
//!
//! The runtime directory is in memory. After a restart of the host, the record contains what is
//! necessary to start the VM again. It is next to the files of VMs from container images.
//!
//! A user can have several runtime directories: root has one in a login session, and another one in
//! a service. A VM in one of them is not visible in the others, so the record names its own. It
//! also identifies the host, because several hosts can share the disk.
//!
//! A migration can keep the name of the VM. Until the removal of the source, the directory then
//! contains two records: that of the source, and an arrival, which afterwards replaces it.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::{collections::BTreeMap, process};

use kiln_api::{HostProcess, Stop, StopReason, Vm, VmState};
use kiln_error_codes::ErrorCode;
use kiln_spec::{UnknownFields, VmSpec};
use serde::{Deserialize, Serialize};

use super::host_identity;
use super::process_identity::ProcessIdentity;
use super::unfinished_fork::UNFINISHED_FORK;
use super::unfinished_merge::UNFINISHED_MERGE;
use super::unfinished_migration::UNFINISHED_MIGRATION;
use crate::failure::Failure;
use crate::runtime_directory::not_usable;

/// The name of the record in the directory of the VM. Temporary files have an additional suffix.
const RECORD: &str = "vm.json";

/// The name of the record of a VM that has arrived while the source with the same name still had
/// its own.
const ARRIVAL: &str = "vm.json.arrived";

/// The names of all records in the directory of a VM.
pub(crate) const RECORDS: [&str; 2] = [RECORD, ARRIVAL];

/// The record of a VM.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct VmRecord {
    /// The runtime directory that contains the VM.
    pub(super) runtime_directory: PathBuf,
    /// The identity of the host with this directory, if it has one. Every host accepts a record
    /// without an identity.
    pub(super) host: Option<String>,
    /// The process of the VM, unless it had ended already.
    pub(super) process: Option<ProcessIdentity>,
    /// Whether the VM has migrated, and must not start again here. An earlier version of Kiln
    /// refuses a record with this field, and does not start the VM either.
    #[serde(default, skip_serializing_if = "is_false")]
    has_migrated: bool,
    /// The spec, with all defaults filled in. It can contain secrets, for example in the metadata.
    spec: VmSpec,
}

/// Returns whether a value is the default, which is not written.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes a reference"
)]
fn is_false(value: &bool) -> bool {
    !value
}

impl VmRecord {
    /// Returns the record of a VM in a runtime directory.
    fn of(vm: &Vm, runtime_directory: &Path) -> Self {
        let stop = vm.stop.as_ref();
        Self {
            runtime_directory: runtime_directory.to_owned(),
            host: host_identity::of_this_host(),
            process: ProcessIdentity::of(vm.process.id).ok(),
            has_migrated: stop.is_some_and(|stop| stop.reason == StopReason::Migrated),
            spec: vm.spec.clone(),
        }
    }

    /// Returns whether the VM belongs to this host.
    pub(super) fn is_of_this_host(&self) -> bool {
        self.host.is_none() || self.host == host_identity::of_this_host()
    }

    /// Returns the VM, whose process has ended.
    pub(super) fn into_vm(self, name: &str) -> Vm {
        let stop = self.has_migrated.then_some(Stop {
            reason: StopReason::Migrated,
            problem: None,
            exit_code: None,
        });
        Vm {
            name: name.to_owned(),
            state: VmState::Stopped,
            stop,
            panicked: false,
            memory: None,
            cpu: None,
            deadline: None,
            process: HostProcess {
                id: self.process.map_or(0, |process| process.id),
            },
            addresses: BTreeMap::new(),
            disks: BTreeMap::new(),
            lost_writes: BTreeMap::new(),
            spec: self.spec,
        }
    }
}

/// The place of a record.
#[derive(Clone, Debug)]
pub(super) struct RecordPlace {
    /// The directory of the VM on the disk.
    directory: PathBuf,
    /// The name of the file.
    file: &'static str,
}

impl RecordPlace {
    /// Returns the place for the VM with this name. `parent` contains the directories of all VMs.
    pub(super) fn new(parent: &Path, name: &str) -> Self {
        Self {
            directory: parent.join(name),
            file: RECORD,
        }
    }

    /// Returns the place in the same directory for a VM that arrives.
    pub(super) fn of_arrival(&self) -> Self {
        Self {
            directory: self.directory.clone(),
            file: ARRIVAL,
        }
    }

    /// Returns the path of the record.
    pub(super) fn path(&self) -> PathBuf {
        self.directory.join(self.file)
    }

    /// Reads the record, if there is one. A record with an unknown field is from a later version of
    /// Kiln. The VM could lack a protection without this field, so it is an error.
    pub(super) fn read(&self) -> Result<Option<VmRecord>, Failure> {
        let path = self.path();
        let text = match fs::read(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(not_usable(&path, &error)),
        };
        let record = kiln_spec::read_json(&text, UnknownFields::Refuse);
        record.map(Some).map_err(|error| {
            let name = self.directory.file_name().unwrap_or_default();
            Failure {
                code: ErrorCode::RuntimeDirectoryNotUsable,
                detail: format!("cannot use the record {}: {error}", path.display()),
                fix: Some(format!(
                    "use the version of Kiln that wrote it, or delete the VM and its data with \
                     `kiln rm {}`",
                    name.display()
                )),
            }
        })
    }

    /// Writes the record of a VM in a runtime directory.
    pub(super) fn write(&self, vm: &Vm, runtime_directory: &Path) -> Result<(), Failure> {
        let path = self.path();
        let write = || {
            // Only the current user has access.
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.directory)?;
            let unfinished = self.unfinished();
            let mut file = create_private(&unfinished)?;
            let record = VmRecord::of(vm, runtime_directory);
            file.write_all(&serde_json::to_vec_pretty(&record)?)?;
            // After a power failure, the file could otherwise be empty. That of a new VM is not
            // worth the wait for the disk, which a fork into many VMs would multiply.
            if path.exists() {
                kiln_file_sync::sync_all(&file)?;
            }
            fs::rename(&unfinished, &path)?;
            // Without this, the guest could run twice after a crash of the host.
            if record.has_migrated {
                kiln_file_sync::sync_all(&File::open(&self.directory)?)?;
            }
            Ok(())
        };
        write().map_err(|error| {
            // Each process would otherwise leave a file of its own on a full disk.
            let _ = fs::remove_file(self.unfinished());
            not_usable(&path, &error)
        })
    }

    /// Checks that [`Self::write`] can replace the record, also after an addition to the VM.
    pub(super) fn check_writable(&self, vm: &Vm, runtime_directory: &Path) -> Result<(), Failure> {
        let unfinished = self.unfinished();
        let write = || {
            let record = serde_json::to_vec_pretty(&VmRecord::of(vm, runtime_directory))?;
            let mut file = create_private(&unfinished)?;
            let written = file.write_all(&[&record[..], &record].concat());
            // A failed write leaves the file too.
            let removed = fs::remove_file(&unfinished);
            written.and(removed)
        };
        write().map_err(|error| not_usable(&unfinished, &error))
    }

    /// Returns the path of the record while this process writes it. The file of a killed command
    /// stays until the removal of the VM.
    fn unfinished(&self) -> PathBuf {
        let (file, suffix) = (self.file, process::id());
        self.directory.join(format!("{file}.{suffix}"))
    }

    /// Removes the record. An arrival replaces it, if there is one. Otherwise, this also removes
    /// the directory, unless it contains other files of the VM.
    pub(super) fn remove(&self) -> Result<(), Failure> {
        let arrival = self.directory.join(ARRIVAL);
        let remove = || {
            self.replace_unfinished_changes(&arrival)?;
            if self.file == ARRIVAL {
                return fs::remove_file(&arrival);
            }
            match fs::rename(&arrival, self.path()) {
                Err(error) if error.kind() == ErrorKind::NotFound => self.remove_files(),
                replaced => replaced,
            }
        };
        remove().map_err(|error| not_usable(&self.directory, &error))
    }

    /// Removes the files about unfinished changes of this VM. Those of an arrival replace them, if
    /// this is not the arrival itself.
    fn replace_unfinished_changes(&self, arrival: &Path) -> io::Result<()> {
        for change in [UNFINISHED_FORK, UNFINISHED_MERGE, UNFINISHED_MIGRATION] {
            let suffix = change.strip_prefix(RECORD).unwrap_or(change);
            let path = with_suffix(&self.path(), suffix);
            let replaced = if self.file == ARRIVAL {
                fs::remove_file(path)
            } else {
                match fs::rename(with_suffix(arrival, suffix), &path) {
                    Err(error) if error.kind() == ErrorKind::NotFound => fs::remove_file(path),
                    renamed => renamed,
                }
            };
            match replaced {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        Ok(())
    }

    /// Removes the record, the temporary files of killed commands, and the empty directory.
    fn remove_files(&self) -> io::Result<()> {
        let entries = match fs::read_dir(&self.directory) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            if name.to_str().is_some_and(|name| name.starts_with(RECORD)) {
                fs::remove_file(entry.path())?;
            }
        }
        match fs::remove_dir(&self.directory) {
            Err(error) if error.kind() == ErrorKind::DirectoryNotEmpty => Ok(()),
            result => result,
        }
    }
}

/// Returns a path with a suffix after the file name.
pub(super) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

/// Creates an empty file that only the current user can access, or empties an existing one.
fn create_private(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
}
