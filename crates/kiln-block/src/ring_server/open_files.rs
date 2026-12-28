//! The limit of open files, and its division among the VMs.
//!
//! Each connection is an open file of the server, and so is each file of a pending request. Without
//! a division, one VM process could use up all of them, and the server could serve no other VM. A
//! fixed limit for each VM would have to allow the thousands of children that one VM can have, so
//! a few VMs could still use up everything.
//!
//! The descendants of the first VM therefore form branches: a child of the first VM and all of its
//! own descendants. A branch can have as many files as remain for all other VMs:
//!
//! - One branch can use at most half of the files, two branches at most a third each, and so on.
//!   Some always remain for the others.
//! - New connections do not circumvent the limit, because they belong to the branch of the VM that
//!   has introduced them.
//! - The first VM can use all files that remain. All other VMs are its descendants, and their
//!   existing connections do not end.

use std::io;

use kiln_unix_socket::MAX_PASSED_FILES;
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

use super::Client;

/// The number of open files that the server can have, if the host allows it. Most hosts allow only
/// 1,024 by default. A higher number would let the VMs occupy more kernel memory with connections.
const MAXIMUM: u64 = 1 << 14;

/// The number of files that VMs cannot use: those of the message that the server receives, and the
/// few files of the server itself.
const RESERVED: usize = MAX_PASSED_FILES + 11;

/// The number of files that connections leave for pending requests. Existing VMs can therefore
/// create disks when no further VM can connect.
const FOR_REQUESTS: usize = 120;

/// The VMs that share a limit: a child of the first VM, with all of its descendants.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Branch(pub(super) u64);

/// The purpose of additional files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Purpose {
    /// The connection of a new VM.
    Connection,
    /// The files of a request.
    Request,
}

/// The open files that the VMs share.
#[derive(Clone, Copy, Debug)]
pub(super) struct OpenFiles {
    /// The maximum number for connections.
    for_connections: usize,
    /// The maximum number for connections and requests.
    for_all: usize,
}

impl OpenFiles {
    /// Raises the limit of this process to [`MAXIMUM`], or to its hard limit if that is lower.
    pub(super) fn raise_limit() -> io::Result<Self> {
        let limit = getrlimit(Resource::Nofile);
        // `None` is no limit.
        let raised = limit.maximum.unwrap_or(MAXIMUM).min(MAXIMUM);
        if limit.current.is_some_and(|current| current < raised) {
            let current = Some(raised);
            setrlimit(Resource::Nofile, Rlimit { current, ..limit })?;
        }
        Ok(Self::new(usize::try_from(raised).unwrap_or(usize::MAX)))
    }

    /// Divides this number of files. If it is low, each reserve is only half of the files. The
    /// server then ignores messages with too many files.
    pub(super) fn new(limit: usize) -> Self {
        let for_all = limit.saturating_sub(RESERVED).max(limit / 2);
        Self {
            for_connections: for_all.saturating_sub(FOR_REQUESTS).max(for_all / 2),
            for_all,
        }
    }

    /// Returns whether a VM of this branch can have `additional` files. The first VM has no branch.
    pub(super) fn allow(
        self,
        clients: &[Client],
        branch: Option<Branch>,
        additional: usize,
        purpose: Purpose,
    ) -> bool {
        let maximum = match purpose {
            Purpose::Connection => self.for_connections,
            Purpose::Request => self.for_all,
        };
        let remaining = maximum.saturating_sub(clients.iter().map(Client::open_files).sum());
        let used_by_branch = match branch {
            Some(_) => {
                let relatives = clients.iter().filter(|client| client.branch == branch);
                relatives.map(Client::open_files).sum()
            }
            None => 0_usize,
        };
        used_by_branch.saturating_add(additional) <= remaining
    }
}
