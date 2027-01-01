//! Merges of disk layers whose command has not recorded their result yet.
//!
//! After a request, only the process of the VM knows whether the disk uses the merged layer. The
//! user can then remove the original ones, and the VM could not start again from a record that
//! still names them. The command therefore writes a file before its request, and removes it after
//! the record (decision 0279).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::VmDirectory;
use crate::failure::Failure;

/// The name of the file. An earlier version of Kiln removes it like a temporary file.
pub(super) const UNFINISHED_MERGE: &str = "vm.json.merge";

/// The replacement of the lowest layers of a disk with a merged one.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct UnfinishedMerge {
    /// The ID of the disk.
    pub(crate) disk: String,
    /// The merged layers in the record. The process can have replaced further ones, which have no
    /// path.
    pub(crate) layers: Vec<PathBuf>,
    /// The file with their content.
    pub(crate) merged: PathBuf,
}

impl VmDirectory {
    /// Records that a merged layer replaces others. This precedes the request.
    pub(crate) fn write_unfinished_merge(&self, merge: &UnfinishedMerge) -> Result<(), Failure> {
        self.write_beside_record(UNFINISHED_MERGE, merge)
    }

    /// Returns the merge of this VM whose result is not recorded, if there is one.
    pub(crate) fn unfinished_merge(&self) -> Result<Option<UnfinishedMerge>, Failure> {
        self.read_beside_record(UNFINISHED_MERGE)
    }

    /// Records the end of the merge. This follows the record of its result.
    pub(crate) fn remove_unfinished_merge(&self) -> Result<(), Failure> {
        self.remove_beside_record(UNFINISHED_MERGE)
    }
}
