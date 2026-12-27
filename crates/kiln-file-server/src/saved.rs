//! The state of a file server in a snapshot.

use kiln_units::HexBytes;
use serde::{Deserialize, Serialize};

/// The nodes and handles of a guest, by their paths in the shared directory. The files themselves
/// are not part of the state.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SavedFiles {
    /// The number of the next node.
    pub(crate) next_node: u64,
    /// The number of the next open file.
    pub(crate) next_handle: u64,
    /// The files and directories that the guest has looked up. The shared directory itself is not
    /// in the list.
    pub(crate) nodes: Vec<SavedNode>,
    /// The files and directories that the guest has open.
    pub(crate) handles: Vec<SavedHandle>,
}

/// A file or directory that the guest has looked up.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavedNode {
    /// The node number.
    pub(crate) id: u64,
    /// The number of the directory that contains it.
    pub(crate) parent: u64,
    /// The name in that directory, as arbitrary bytes.
    pub(crate) name: HexBytes,
    /// The file type, as in `st_mode`.
    pub(crate) kind: u32,
    /// The number of lookups by the guest, without the forgotten ones.
    pub(crate) lookups: u64,
}

/// A file or directory that the guest has open.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavedHandle {
    /// The handle number.
    pub(crate) id: u64,
    /// The node number.
    pub(crate) node: u64,
    /// The flags for reopening it.
    pub(crate) flags: u32,
}
