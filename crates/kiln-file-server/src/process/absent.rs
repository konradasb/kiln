//! The absence of file servers. A server must be confined to its directory, and access the files
//! only through open descriptors. Both need system calls of Linux.

use std::convert::Infallible;
use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

use crate::{Access, ExtendedAttributes};

/// The means to confine a server. No value of this type exists.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Barrier(Infallible);

impl Barrier {
    /// Fails, because file servers require Linux.
    pub(crate) fn of_this_process() -> io::Result<Self> {
        let detail = "shared directories require Linux";
        Err(io::Error::new(ErrorKind::Unsupported, detail))
    }

    /// Checks that a server can be confined.
    pub(crate) fn require(self) -> io::Result<()> {
        self.never()
    }

    /// Returns any type, because no value of this one exists.
    pub(crate) fn never<T>(self) -> T {
        match self.0 {}
    }
}

/// Starts a server. No caller has the [`Barrier`] that precedes this call.
pub(crate) fn start(
    _directory: &OwnedFd,
    _access: Access,
    _extended_attributes: ExtendedAttributes,
    _socket: &UnixStream,
    _limit: Option<usize>,
) -> io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}
