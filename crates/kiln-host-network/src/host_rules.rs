//! The rules of the host that forward the packets of a guest.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

/// The rules of the host that forward the packets of a guest. The kernel removes the rules when
/// this value is dropped or the process ends.
#[derive(Debug)]
pub struct HostRules {
    /// The socket that owns the rules.
    owner: OwnedFd,
}

/// Allows passing the rules to another process, which then keeps them.
impl From<HostRules> for OwnedFd {
    fn from(rules: HostRules) -> Self {
        rules.owner
    }
}

/// Accepts rules from another process. The file descriptor is not checked, because it is only kept
/// open.
impl From<OwnedFd> for HostRules {
    fn from(owner: OwnedFd) -> Self {
        Self { owner }
    }
}

/// The rules exist as long as any process has this file descriptor open.
impl AsFd for HostRules {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.owner.as_fd()
    }
}
