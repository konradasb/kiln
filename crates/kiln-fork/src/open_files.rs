//! The limit of open files of a server for a family of forked VMs, and its division among the VMs.
//!
//! A server process of a VM also serves the forks of the VM. Each connection is an open file of the
//! server, and so is each file that the server keeps for a request. Without a division, one VM
//! process could use up all of them, and the server could serve no other VM. A fixed limit for each
//! VM would have to allow the thousands of children that one VM can have, so a few VMs could still
//! use up everything.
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

/// The number of open files that a server can have, if the host allows it. Most hosts allow only
/// 1,024 by default. A higher number would let the VMs occupy more kernel memory with connections.
const MAXIMUM: u64 = 1 << 14;

/// The number of files that VMs cannot use: those of the message that the server receives, and the
/// few files of the server itself.
const RESERVED: usize = MAX_PASSED_FILES + 11;

/// The number of files that connections leave for requests. The server can therefore still handle
/// requests of existing VMs when no further VM can connect.
const FOR_REQUESTS: usize = 120;

/// The VMs that share a limit: a child of the first VM, with all of its descendants.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Branch(u64);

/// The purpose of additional files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Purpose {
    /// The connection of a new VM.
    Connection,
    /// The files that the server keeps for a request.
    Request,
}

/// The open files that a server keeps for a VM.
#[derive(Clone, Copy, Debug)]
pub struct Usage {
    /// The branch of the VM, or `None` for the first VM.
    pub branch: Option<Branch>,
    /// The number of files.
    pub files: usize,
}

/// The open files of a server, which the VMs of a family share.
#[derive(Debug)]
pub struct SharedOpenFiles {
    /// The maximum number for connections.
    for_connections: usize,
    /// The maximum number for connections and requests.
    for_all: usize,
    /// The number of the next branch.
    next_branch: u64,
}

impl SharedOpenFiles {
    /// Raises the limit of this process to 16,384 files, or to its hard limit if that is lower, and
    /// divides these files. A higher limit stays as it is, but the VMs cannot use more files.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the change.
    pub fn raise_limit() -> io::Result<Self> {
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
    /// server cannot receive messages with too many files then, and must ignore them.
    #[must_use]
    pub fn new(limit: usize) -> Self {
        let for_all = limit.saturating_sub(RESERVED).max(limit / 2);
        Self {
            for_connections: for_all.saturating_sub(FOR_REQUESTS).max(for_all / 2),
            for_all,
            next_branch: 0,
        }
    }

    /// Returns the branch of a new VM whose parent is in the branch `parent`. The first VM has no
    /// branch, and each of its children starts one.
    pub fn branch_of_child(&mut self, parent: Option<Branch>) -> Branch {
        parent.unwrap_or_else(|| {
            let branch = Branch(self.next_branch);
            self.next_branch = self.next_branch.wrapping_add(1);
            branch
        })
    }

    /// Returns whether a VM of this branch can have `additional` files. `usages` contains all files
    /// that the server keeps for VMs, in any number of parts.
    #[must_use]
    pub fn allow(
        &self,
        usages: impl Iterator<Item = Usage>,
        branch: Option<Branch>,
        additional: usize,
        purpose: Purpose,
    ) -> bool {
        let maximum = match purpose {
            Purpose::Connection => self.for_connections,
            Purpose::Request => self.for_all,
        };
        let (mut used, mut used_by_branch) = (0_usize, 0_usize);
        for usage in usages {
            used = used.saturating_add(usage.files);
            if branch.is_some() && usage.branch == branch {
                used_by_branch = used_by_branch.saturating_add(usage.files);
            }
        }
        used_by_branch.saturating_add(additional) <= maximum.saturating_sub(used)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the number of single files that a VM of this branch can add.
    fn available(
        open_files: &SharedOpenFiles,
        others: &[Usage],
        branch: Option<Branch>,
        purpose: Purpose,
    ) -> usize {
        let mut files = 0;
        loop {
            let usages = others.iter().copied().chain([Usage { branch, files }]);
            if !open_files.allow(usages, branch, 1, purpose) {
                return files;
            }
            files += 1;
        }
    }

    #[test]
    fn a_branch_leaves_as_many_files_as_it_uses() {
        let mut open_files = SharedOpenFiles::new(1024);
        // 264 of the 1,024 files are reserved, and 120 are only for requests.
        let first = open_files.branch_of_child(None);
        let second = open_files.branch_of_child(None);
        assert_ne!(first, second);
        assert_eq!(open_files.branch_of_child(Some(first)), first);
        for (purpose, maximum) in [(Purpose::Connection, 640), (Purpose::Request, 760)] {
            assert_eq!(available(&open_files, &[], None, purpose), maximum);
            let half = available(&open_files, &[], Some(first), purpose);
            assert_eq!(half, maximum / 2);
            let branch = Some(first);
            let of_first = Usage {
                branch,
                files: half,
            };
            let quarter = available(&open_files, &[of_first], Some(second), purpose);
            assert_eq!(quarter, maximum / 4);
        }
    }

    #[test]
    fn a_low_limit_leaves_files_for_each_purpose() {
        let open_files = SharedOpenFiles::new(100);
        let maximum = |purpose| available(&open_files, &[], None, purpose);
        assert_eq!(maximum(Purpose::Connection), 25);
        assert_eq!(maximum(Purpose::Request), 50);
    }
}
