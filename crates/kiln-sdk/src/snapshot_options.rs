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
    /// Disks with a temporary overlay, and the disks with these IDs, each of which must have an
    /// overlay.
    Named(Vec<String>),
}

impl SnapshotDisks {
    /// Returns the first of the IDs that no disk with an overlay has. Its content would be missing
    /// from the snapshot.
    pub(crate) fn unknown_in(&self, disks: &[DiskSpec]) -> Option<&str> {
        let Self::Named(ids) = self else {
            return None;
        };
        let is_unknown = |id: &&String| {
            let mut disks = disks.iter();
            !disks.any(|disk| disk.id.as_ref() == Some(id) && disk.has_overlay())
        };
        ids.iter().find(is_unknown).map(String::as_str)
    }

    /// Returns whether the snapshot includes a disk.
    pub(crate) fn include(&self, disk: &DiskSpec) -> bool {
        match self {
            Self::Temporary => disk.temporary_overlay.is_some(),
            Self::WithOverlay => disk.has_overlay(),
            Self::Named(ids) => {
                let is_named = disk.id.as_ref().is_some_and(|id| ids.contains(id));
                disk.temporary_overlay.is_some() || is_named
            }
        }
    }
}
