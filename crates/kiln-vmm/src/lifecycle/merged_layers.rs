//! Merged disk layers for a running VM.
//!
//! Each fork of a VM can add a layer to its disks, and the number of layers is limited. A client
//! merges the lowest layers while the VM runs, because the confined process of the VM can neither
//! open nor create files. The VM then uses the merged layer in place of the original ones. A layer
//! that a fork adds during the merge is above them, and stays.

use std::fs::File;
use std::path::PathBuf;

use kiln_block::DiskError;
use kiln_error_codes::ErrorCode;
use kiln_spec::DiskSpec;
use thiserror::Error;

use super::saving::Restless;
use super::{Phase, Vm, VmState};
use crate::MachineError;
use crate::machine::code_of_disk_error;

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

/// The reason why a VM cannot use a merged layer. The VM continues as before, unless the variant
/// says otherwise.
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
            Self::Machine(error) => error.code(),
        }
    }

    /// Returns the fix, if the text of the error does not contain it.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::Machine(error) => error.fix(),
            _ => None,
        }
    }
}

impl Vm {
    /// Replaces the lowest layers of a disk with one merged layer. The content of the disk stays
    /// the same, and the spec of the VM contains the merged layer from then on. The guest is paused
    /// in the meantime.
    ///
    /// Children and snapshots of the VM still use the original layers, so the caller must keep
    /// their files.
    ///
    /// # Errors
    ///
    /// Fails if the VM is not forkable or is neither running nor paused, if the disk does not
    /// exist, or if the file does not contain exactly the lowest `count` layers of its spec.
    pub fn use_merged_layer(
        &mut self,
        id: &str,
        merged: MergedLayer,
    ) -> Result<(), MergedLayerError> {
        if !self.spec.lifecycle.forkable {
            return Err(MergedLayerError::NotForkable);
        }
        let position = self.disk_ids().position(|known| known == id);
        let position = position.ok_or_else(|| MergedLayerError::NoDisk {
            id: id.to_owned(),
            known: super::list_of_ids(self.disk_ids()),
        })?;
        let (mut machine, afterwards) = self.come_to_rest().map_err(|error| match error {
            Restless::State(state) => MergedLayerError::NoGuest { state },
            Restless::Saving => MergedLayerError::SnapshotInProgress,
            Restless::Debugged => MergedLayerError::DebuggerAttached,
            Restless::Unchanged(error) => MergedLayerError::Machine(error),
            Restless::Ended => MergedLayerError::Ended,
        })?;
        let MergedLayer { count, path, file } = merged;
        let replaced = machine.use_merged_layer(position, count, &path, file);
        let machine = machine.wake();
        self.spec.disks.clone_from(&machine.spec().disks);
        self.phase = Phase::Paused(Box::new(machine));
        self.go_on(afterwards);
        replaced.map_err(|source| MergedLayerError::Disk {
            id: id.to_owned(),
            path,
            source,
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
