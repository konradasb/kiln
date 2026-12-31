//! Merged disk layers for a running VM.
//!
//! Each fork of a VM can add a layer to its disks, and the number of layers is limited. A client
//! merges the lowest layers while the VM runs, because the confined process of the VM can neither
//! open nor create files. The VM then uses the merged layer in place of the original ones. A layer
//! that a fork adds during the merge is above them, and stays.
//!
//! The client cannot read layers without a path, such as former temporary overlays. The VM
//! therefore first merges them into a file that the client has created.

use std::fs::File;
use std::path::PathBuf;

use kiln_block::DiskError;
use kiln_error_codes::ErrorCode;
use kiln_spec::DiskSpec;
use thiserror::Error;

use super::rest::{Released, Restless};
use super::saving::UnfinishedSnapshot;
use super::{Phase, Vm, VmState};
use crate::machine::code_of_disk_error;
use crate::snapshot::{SnapshotError, problem_of};
use crate::{MachineError, RestingMachine};

/// A layer with the content of several others.
#[derive(Debug)]
pub struct MergedLayer {
    /// The number of layers in the file. They are the lowest ones of the disk.
    pub count: usize,
    /// The path for the spec of the VM.
    pub path: PathBuf,
    /// The file, open for reading only.
    pub file: File,
}

/// The reason why a VM cannot merge layers or use a merged layer. The VM continues as before,
/// unless the variant says otherwise.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum MergedLayerError {
    /// The confinement of the VM process does not allow new rings. Only a fork adds layers, so
    /// other VMs do not need this.
    #[error("the VM is not forkable, and only the layers of a forkable VM can be replaced")]
    NotForkable,
    /// The VM is neither running nor paused.
    #[error("the VM is {state}, and layers can be replaced only in a running or paused VM")]
    NoGuest {
        /// The state of the VM.
        state: VmState,
    },
    /// A snapshot in progress reads the layers.
    #[error("a snapshot of the VM is in progress")]
    SnapshotInProgress,
    /// A debugger is attached to the VM, and controls when the guest runs.
    #[error("a debugger is attached to the VM")]
    DebuggerAttached,
    /// The disk does not exist.
    #[error("the VM has no disk `{id}`; its disks: {known}")]
    NoDisk {
        /// The requested ID.
        id: String,
        /// The existing IDs.
        known: String,
    },
    /// The disk cannot use the layer.
    #[error("the disk `{id}` cannot use the merged layer {}: {source}", path.display())]
    Disk {
        /// The ID of the disk.
        id: String,
        /// The path of the merged layer.
        path: PathBuf,
        /// The cause.
        source: DiskError,
    },
    /// The merged layer cannot be written to this file.
    #[error("cannot write the merged layer: the file {problem}")]
    WrongFile {
        /// The reason.
        problem: &'static str,
    },
    /// The merge of the layers cannot start.
    #[error(transparent)]
    NotStarted(SnapshotError),
    /// The devices do not come to rest.
    #[error(transparent)]
    Machine(#[from] MachineError),
    /// The machine has failed, and the VM has stopped.
    #[error("the VM has stopped")]
    Ended,
}

impl MergedLayerError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotForkable => ErrorCode::NotForkable,
            Self::NoGuest { .. } | Self::Ended => ErrorCode::StateNotAllowed,
            Self::SnapshotInProgress => ErrorCode::SnapshotInProgress,
            Self::DebuggerAttached => ErrorCode::DebuggerAttached,
            Self::NoDisk { .. } => ErrorCode::DeviceNotFound,
            Self::Disk { source, .. } => code_of_disk_error(source),
            Self::WrongFile { .. } => ErrorCode::OverlayNotUsable,
            Self::NotStarted(error) => error.code(),
            Self::Machine(error) => error.code(),
        }
    }

    /// Returns the fix, if the text of the error does not contain it.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::NotStarted(error) => error.fix(),
            Self::Machine(error) => error.fix(),
            _ => None,
        }
    }
}

impl From<Restless> for MergedLayerError {
    fn from(error: Restless) -> Self {
        match error {
            Restless::State(state) => Self::NoGuest { state },
            Restless::Saving => Self::SnapshotInProgress,
            Restless::Debugged => Self::DebuggerAttached,
            Restless::Unchanged(error) => Self::Machine(error),
            Restless::Ended => Self::Ended,
        }
    }
}

impl Vm {
    /// Starts to merge all layers of a disk that its spec does not contain into the empty file
    /// `merged`. They are former temporary overlays, or come from the snapshot from which the VM
    /// was restored. [`Self::take_snapshot_outcome`] returns their number, and
    /// [`Self::cancel_snapshot`] cancels the merge. The file stays empty if there are no such
    /// layers.
    ///
    /// The guest is paused briefly at the start, and runs during the merge. Forks and snapshots are
    /// not possible in the meantime. A stop of the VM or a reboot of the guest ends the merge.
    ///
    /// # Errors
    ///
    /// Fails if the VM is not forkable or is neither running nor paused, if a snapshot is in
    /// progress, if the disk does not exist or has no overlay, or if the file is not an empty
    /// regular file.
    pub fn merge_unlisted_layers(
        &mut self,
        id: &str,
        merged: File,
    ) -> Result<(), MergedLayerError> {
        let problem = match problem_of(&merged) {
            Ok(problem) => problem,
            Err(_) => Some("has no readable metadata"),
        };
        if let Some(problem) = problem {
            return Err(MergedLayerError::WrongFile { problem });
        }
        if self.snapshot_outcome.is_some() {
            // The client of the previous snapshot must not receive the result of this merge.
            return Err(MergedLayerError::SnapshotInProgress);
        }
        let merge = self.with_disk_at_rest(id, |machine, position| {
            machine.begin_layer_merge(position, merged)
        })?;
        let merge = merge.map_err(MergedLayerError::NotStarted)?;
        if !matches!(self.phase, Phase::Running(_) | Phase::Paused(_)) {
            // The machine has failed to resume, and does not report the end of the merge.
            merge.cancel();
            return Err(MergedLayerError::Ended);
        }
        self.unfinished_snapshot = Some(UnfinishedSnapshot::Layers(merge));
        self.snapshot_trace = kiln_trace::current();
        Ok(())
    }

    /// Replaces the lowest layers of a disk with one merged layer. The content of the disk stays
    /// the same, and the spec of the VM contains the merged layer from then on, also if it did not
    /// contain all of the original ones. The guest is paused in the meantime.
    ///
    /// Children and snapshots of the VM still use the original layers, so the caller must keep
    /// their files.
    ///
    /// # Errors
    ///
    /// Fails if the VM is not forkable or is neither running nor paused, if the disk does not
    /// exist, or if the file does not contain exactly its lowest `count` layers.
    pub fn use_merged_layer(
        &mut self,
        id: &str,
        merged: MergedLayer,
    ) -> Result<(), MergedLayerError> {
        let MergedLayer { count, path, file } = merged;
        let replaced = self.with_disk_at_rest(id, |machine, position| {
            machine.use_merged_layer(position, count, &path, file)
        })?;
        replaced.map_err(|source| MergedLayerError::Disk {
            id: id.to_owned(),
            path,
            source,
        })
    }

    /// Calls `work` with the machine at rest and the position of a disk. The guest is paused in the
    /// meantime. The spec of the VM then contains the changes to the disks.
    fn with_disk_at_rest<T>(
        &mut self,
        id: &str,
        work: impl FnOnce(&mut RestingMachine, usize) -> T,
    ) -> Result<T, MergedLayerError> {
        if !self.spec.lifecycle.forkable {
            return Err(MergedLayerError::NotForkable);
        }
        self.position_of_disk(id)?;
        let (mut machine, afterwards) = self.come_to_rest(Released::Removed)?;
        // The guest may have released a disk immediately before the pause, which changes the
        // positions.
        let position = self.position_of_disk(id);
        let result = position.map(|position| work(&mut machine, position));
        let machine = machine.wake();
        self.spec.disks.clone_from(&machine.spec().disks);
        self.phase = Phase::Paused(Box::new(machine));
        self.go_on(afterwards);
        result
    }

    /// Returns the position of a disk in the spec.
    fn position_of_disk(&self, id: &str) -> Result<usize, MergedLayerError> {
        let position = self.disk_ids().position(|known| known == id);
        position.ok_or_else(|| MergedLayerError::NoDisk {
            id: id.to_owned(),
            known: super::list_of_ids(self.disk_ids()),
        })
    }
}

/// Replaces the lowest `count` layers in the spec of a disk.
pub(crate) fn replace_lowest_layers(disk: &mut DiskSpec, count: usize, merged: PathBuf) {
    let above = disk.layers.split_off(count.min(disk.layers.len()));
    disk.layers = [vec![merged], above].concat();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_merged_layer_precedes_the_remaining_layers() {
        let layers = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        let mut disk = DiskSpec {
            layers: layers(&["a", "b", "c"]),
            ..DiskSpec::new("disk")
        };
        replace_lowest_layers(&mut disk, 2, "ab".into());
        assert_eq!(disk.layers, layers(&["ab", "c"]));
        replace_lowest_layers(&mut disk, 2, "abc".into());
        assert_eq!(disk.layers, layers(&["abc"]));
    }
}
