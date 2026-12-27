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
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SnapshotDisks {
    /// Disks with a temporary overlay, whose content would otherwise be lost.
    #[default]
    Temporary,
    /// All disks with an overlay. The snapshot can then be restored while the original VM continues
    /// to run. A restored VM needs new overlays for these disks.
    WithOverlay,
}

impl SnapshotDisks {
    /// Returns whether the snapshot includes a disk.
    pub(crate) fn include(self, disk: &DiskSpec) -> bool {
        match self {
            Self::Temporary => disk.temporary_overlay.is_some(),
            Self::WithOverlay => disk.has_overlay(),
        }
    }
}
