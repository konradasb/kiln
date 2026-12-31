//! The state of a file server in a snapshot.

use kiln_units::HexBytes;
use serde::{Deserialize, Serialize};

/// The nodes and handles of a guest, by their paths in the shared directory. The files themselves
/// are not part of the state.
///
/// The optional fields do not exist in the states of Kiln 1.0.1 and earlier.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SavedFiles {
    /// The number of the next node.
    pub(crate) next_node: u64,
    /// The number of the next open file.
    pub(crate) next_handle: u64,
    /// The identity of the shared directory. The identities of the nodes are only valid in the same
    /// directory, and not in a copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) directory: Option<SavedIdentity>,
    /// The files and directories that the guest has looked up. The shared directory itself is not
    /// in the list.
    pub(crate) nodes: Vec<SavedNode>,
    /// The files and directories that the guest has open.
    pub(crate) handles: Vec<SavedHandle>,
}

/// More numbers of nodes or handles than a server can issue in its lifetime: at 1 million per
/// second, it would need 9 years.
const MAX_ISSUED: u64 = 1 << 48;

impl SavedFiles {
    /// Returns the state that replaces the one of a lost server. The server had started with this
    /// number.
    ///
    /// The guest still has open files with numbers of that server. The next server therefore issues
    /// only larger ones, so that a write to such a file fails, and does not reach another file.
    pub(crate) fn of_lost_server(first_number: u64) -> Self {
        let next = first_number.saturating_add(MAX_ISSUED);
        Self {
            next_node: next,
            next_handle: next,
            directory: None,
            nodes: Vec::new(),
            handles: Vec::new(),
        }
    }

    /// Returns a number that is larger than all of this state.
    pub(crate) fn first_number(&self) -> u64 {
        self.next_node.max(self.next_handle)
    }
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
    /// The identity of the file, if the guest has it or a file below it open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) identity: Option<SavedIdentity>,
}

/// The identity of a file or directory on the host.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavedIdentity {
    /// The inode number.
    pub(crate) inode: u64,
    /// The seconds of the creation time.
    pub(crate) created_seconds: i64,
    /// The nanoseconds of the creation time.
    pub(crate) created_nanoseconds: u32,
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
