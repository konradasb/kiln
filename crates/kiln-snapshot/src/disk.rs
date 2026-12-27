//! Disks in a snapshot.

use serde::{Deserialize, Serialize};

/// The prefix of the file names, which prevents conflicts between disk IDs and other files.
const PREFIX: &str = "disk-";

/// The maximum length of a disk ID in a file name, in bytes.
const MAX_ID_LENGTH: usize = 200;

/// A disk in a snapshot.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SavedDisk {
    /// The ID of the disk in the spec of the VM.
    pub id: String,
    /// The contents of the file.
    pub contents: DiskContents,
}

/// The part of a disk in a snapshot. The snapshot never includes the base and the layers listed in
/// the spec.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiskContents {
    /// All writes of the guest.
    Full,
    /// The writes since the parent snapshot, which must include the disk too.
    Changes,
    /// No data, because the disk has not changed since the parent snapshot.
    Unchanged,
}

impl SavedDisk {
    /// Returns the name of the file for a disk with this ID.
    #[must_use]
    pub fn file_name(id: &str) -> String {
        format!("{PREFIX}{id}")
    }

    /// Returns whether the ID is usable in a file name, without references to other directories.
    pub(crate) fn has_file_name(&self) -> bool {
        (1..=MAX_ID_LENGTH).contains(&self.id.len()) && !self.id.contains(['/', '\0'])
    }
}
