//! Forks whose command has not recorded their result yet.
//!
//! The result of a fork becomes known only to the process of the VM, and the command records it
//! afterwards. A kill of the command in between would leave children that no command finds, and a
//! VM that cannot start again, because its record names an overlay that the fork has frozen. The
//! command therefore writes a file in the directory of the VM and of each child before its request,
//! and removes it after the record. The next command completes the work of a killed one (decision
//! 0279).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kiln_api::Vm;
use kiln_spec::UnknownFields;
use kiln_vmm::OverlayPosition;
use serde::{Deserialize, Serialize};

use super::{Attempt, VmDirectory, not_usable, remove_file_if_present};
use crate::failure::Failure;

/// The name of the file. An earlier version of Kiln removes it like a temporary file.
pub(super) const UNFINISHED_FORK: &str = "vm.json.fork";

/// Paths of overlays, by the ID of the disk.
pub(crate) type Overlays = BTreeMap<String, Vec<PathBuf>>;

/// A fork that has begun, from the view of one VM.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum UnfinishedFork {
    /// The VM is forked. Its record names the overlays from before the fork.
    Parent {
        /// The new overlays, which the VM may use.
        new_overlays: Overlays,
    },
    /// The VM is a child, whose process may not exist.
    Child {
        /// The description of the child, which becomes its record. The layers in the spec are those
        /// of the parent before the fork.
        vm: Box<Vm>,
        /// The overlays of the parent, which may have become layers of the child.
        parent_overlays: Overlays,
    },
}

/// The content of the file.
#[derive(Deserialize, Serialize)]
struct Document {
    /// The description of the child. `None` for the forked VM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    child: Option<Box<Vm>>,
    /// The new overlays of the forked VM, or the overlays of the parent of a child.
    overlays: Overlays,
}

impl From<Document> for UnfinishedFork {
    fn from(document: Document) -> Self {
        let Document { child, overlays } = document;
        match child {
            Some(vm) => Self::Child {
                vm,
                parent_overlays: overlays,
            },
            None => Self::Parent {
                new_overlays: overlays,
            },
        }
    }
}

impl From<&UnfinishedFork> for Document {
    fn from(fork: &UnfinishedFork) -> Self {
        match fork.clone() {
            UnfinishedFork::Parent { new_overlays } => Self {
                child: None,
                overlays: new_overlays,
            },
            UnfinishedFork::Child {
                vm,
                parent_overlays,
            } => Self {
                child: Some(vm),
                overlays: parent_overlays,
            },
        }
    }
}

impl VmDirectory {
    /// Records that a fork of this VM begins. This precedes the request.
    pub(crate) fn write_unfinished_fork(&self, fork: &UnfinishedFork) -> Result<(), Failure> {
        let [path, _] = self.paths_of_unfinished_fork();
        let write = || {
            // The rename is atomic, so that a kill leaves no incomplete file.
            let unfinished = path.with_extension("fork.new");
            fs::write(
                &unfinished,
                serde_json::to_vec_pretty(&Document::from(fork))?,
            )?;
            fs::rename(&unfinished, &path)
        };
        write().map_err(|error| not_usable(&path, &error))
    }

    /// Returns the fork of this VM whose result is not recorded, if there is one.
    pub(crate) fn unfinished_fork(&self) -> Result<Option<UnfinishedFork>, Failure> {
        for path in self.paths_of_unfinished_fork() {
            let text = match fs::read(&path) {
                Ok(text) => text,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(not_usable(&path, &error)),
            };
            let document: Document = kiln_spec::read_json(&text, UnknownFields::Ignore)?;
            return Ok(Some(document.into()));
        }
        Ok(None)
    }

    /// Records the end of the fork. This follows the record of its result.
    pub(crate) fn remove_unfinished_fork(&self) -> Result<(), Failure> {
        let mut paths = self.paths_of_unfinished_fork().into_iter();
        paths.try_for_each(|path| remove_file_if_present(&path))
    }

    /// Returns the paths of the file. The first one is that of a new file. It is next to the record
    /// on the disk if there is one, so that it also exists after a restart of the host.
    fn paths_of_unfinished_fork(&self) -> [PathBuf; 2] {
        let here = self.path.join(UNFINISHED_FORK);
        let record = self.place_of_own_record().ok().flatten();
        let record = record.map(|place| {
            let mut path = place.path().into_os_string();
            path.push(".fork");
            PathBuf::from(path)
        });
        [record.unwrap_or_else(|| here.clone()), here]
    }

    /// Lists the child of a fork whose command was killed before it had recorded the child. If the
    /// child has never existed, this removes its files instead.
    ///
    /// A process with the lock is that of the child, or that of the VM, which then still has the
    /// request. Without a process, only a child whose overlay has content has existed.
    pub(in crate::runtime_directory) fn complete_unfinished_child(&self) -> Result<(), Failure> {
        if self.has_vm() || !self.path.join(UNFINISHED_FORK).exists() {
            return Ok(());
        }
        // The command of the fork holds this lock for its lifetime.
        let Ok(Some(_change)) = self.lock_changes_within(Duration::ZERO, &|| true) else {
            return Ok(());
        };
        let fork = self.unfinished_fork()?;
        let Some(UnfinishedFork::Child { vm, .. }) = fork.filter(|_| !self.has_vm()) else {
            return Ok(());
        };
        let Attempt::Acquired(lock) = self.try_lock()? else {
            return self.write_background_vm(&vm).map(drop);
        };
        let overlays: Vec<_> = vm
            .spec
            .disks
            .iter()
            .filter_map(|disk| disk.overlay.as_deref())
            .collect();
        if overlays.iter().any(|overlay| is_used(overlay)) {
            return self.write_background_vm(&vm).map(drop);
        }
        // A later fork can use the path of a removed overlay for another child, so this directory
        // is removed first.
        self.remove(&lock)?;
        let mut overlays = overlays.into_iter();
        overlays.try_for_each(remove_file_if_present)
    }
}

/// Returns whether a VM has used an overlay. A file that cannot be read may contain data.
fn is_used(overlay: &Path) -> bool {
    match File::open(overlay) {
        Ok(file) => !matches!(OverlayPosition::read(&file), Ok(None)),
        Err(error) => error.kind() != ErrorKind::NotFound,
    }
}
