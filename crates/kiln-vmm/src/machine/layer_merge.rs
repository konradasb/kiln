//! The merge of the layers that the spec of a disk does not contain.
//!
//! No other process can read these layers: they have no path, and the VM processes keep the maps of
//! former temporary overlays only in memory. The loader thread therefore writes their content to a
//! file of the client. The devices are at rest only while this thread receives the layers. The
//! guest runs during the copy.

use std::fs::File;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kiln_block::{DiskError, UnlistedLayers};
use kiln_snapshot::SnapshotId;

use super::RestingMachine;
use crate::snapshot::{LayerCounts, SnapshotError, random_snapshot_id};

/// A merge for the loader thread.
#[derive(Debug)]
pub(super) struct LayerMergeJob {
    /// The ID of the merge in the event that reports its result.
    pub(super) id: SnapshotId,
    /// The layers.
    layers: UnlistedLayers,
    /// The empty file for the merged layer.
    merged: File,
    /// Cleared when the merge is cancelled.
    is_wanted: Arc<AtomicBool>,
}

/// A merge in progress.
#[derive(Debug)]
pub(crate) struct LayerMerge {
    /// The ID of the merge.
    id: SnapshotId,
    /// Whether the merge is still wanted. A cancellation clears this flag.
    is_wanted: Arc<AtomicBool>,
}

impl LayerMergeJob {
    /// Writes the merged layer, and makes it durable.
    pub(super) fn write(&self) -> Result<LayerCounts, SnapshotError> {
        let is_wanted = || self.is_wanted.load(Ordering::Relaxed);
        self.layers
            .merge_into(&self.merged, is_wanted)
            .map_err(|source| SnapshotError::LayersNotMerged { source })?;
        Ok(LayerCounts {
            listed: self.layers.listed_count(),
            unlisted: self.layers.count(),
        })
    }
}

impl LayerMerge {
    /// Returns the ID of the merge.
    pub(crate) fn id(&self) -> SnapshotId {
        self.id
    }

    /// Cancels the merge without waiting.
    pub(crate) fn cancel(&self) {
        self.is_wanted.store(false, Ordering::Relaxed);
    }
}

impl RestingMachine {
    /// Starts to merge the layers of a disk that its spec does not contain into an empty file. The
    /// event [`SnapshotEnded`](crate::MachineEvent::SnapshotEnded) reports the result.
    ///
    /// # Errors
    ///
    /// Fails if the disk has no overlay, or if the host cannot provide random numbers.
    pub(crate) fn begin_layer_merge(
        &self,
        position: usize,
        merged: File,
    ) -> Result<LayerMerge, SnapshotError> {
        let not_merged = |source| SnapshotError::LayersNotMerged { source };
        let disk = self.parts.io_devices.disks.get(position);
        let disk = disk.ok_or(DiskError::NotShareable).map_err(not_merged)?;
        let layers = disk.unlisted_layers().map_err(not_merged)?;
        let id = random_snapshot_id()?;
        let is_wanted = Arc::new(AtomicBool::new(true));
        self.parts.loader.merge_layers(LayerMergeJob {
            id,
            layers,
            merged,
            is_wanted: Arc::clone(&is_wanted),
        });
        Ok(LayerMerge { id, is_wanted })
    }
}
