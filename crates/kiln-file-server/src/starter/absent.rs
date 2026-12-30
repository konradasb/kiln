//! The absence of the process that starts file servers.

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use crate::process::Barrier;
use crate::{Access, Connection, ExtendedAttributes};

/// The connection of a VM to the process that starts its file servers. No value of this type
/// exists on this system.
#[derive(Debug)]
pub struct ServerStarter(Barrier);

impl ServerStarter {
    /// Fails, because file servers require Linux.
    ///
    /// # Errors
    ///
    /// Always.
    pub fn start() -> io::Result<Self> {
        Barrier::of_this_process().map(Self)
    }

    /// Starts a file server for an open directory.
    ///
    /// # Errors
    ///
    /// No caller exists.
    pub fn start_server(
        &self,
        _directory: &OwnedFd,
        _access: Access,
        _extended_attributes: ExtendedAttributes,
    ) -> io::Result<Connection> {
        self.0.never()
    }

    /// Returns the connection for a child.
    ///
    /// # Errors
    ///
    /// No caller exists.
    pub fn for_child(&self) -> io::Result<Self> {
        self.0.never()
    }
}

impl AsFd for ServerStarter {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.never()
    }
}
