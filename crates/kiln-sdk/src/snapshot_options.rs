//! Options for a snapshot.

use kiln_spec::DiskSpec;

/// Options for a snapshot.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SnapshotOptions {
    /// The [`Snapshot::id`](kiln_api::Snapshot::id) of the parent of an incremental snapshot. The
    /// parent must be the most recent snapshot of the VM, or the snapshot from which the VM was
    /// restored if none was created since. An incremental snapshot contains only the changes since
    /// its parent, so it is small and pauses the VM only briefly. This requires
    /// `memory.track_changes` in the spec. Without a parent, the snapshot is complete.
    pub parent: Option<String>,
    /// The disks to include.
    pub disks: SnapshotDisks,
}

/// The disks to include in a snapshot.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum SnapshotDisks {
    /// Disks with a temporary overlay, whose content would otherwise be lost.
    #[default]
    Temporary,
    /// All disks with an overlay. The snapshot can then be restored while the original VM continues
    /// to run. A restored VM needs new overlays for these disks.
    WithOverlay,
    /// Disks with a temporary overlay, and the disks with an overlay that have these IDs.
    Named(Vec<String>),
}

impl SnapshotDisks {
    /// Returns whether the snapshot includes a disk.
    pub(crate) fn include(&self, disk: &DiskSpec) -> bool {
        match self {
            Self::Temporary => disk.temporary_overlay.is_some(),
            Self::WithOverlay => disk.has_overlay(),
            Self::Named(ids) => {
                let is_named = disk.id.as_ref().is_some_and(|id| ids.contains(id));
                disk.temporary_overlay.is_some() || (is_named && disk.has_overlay())
            }
        }
    }
}
