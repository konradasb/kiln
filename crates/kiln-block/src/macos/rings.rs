//! The absence of `io_uring`. The worker executes all requests with synchronous system calls.
#![expect(clippy::unused_self, reason = "Linux needs the value")]

use std::convert::Infallible;
use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::ops::Range;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use kiln_confinement::{Confinement, ConfinementError};
use kiln_units::ByteSize;
use libc::iovec;

use crate::disk_file::DiskFile;
use crate::ring::Clearing;
use crate::socket_types::SocketTypes;

/// The maximum number of hints in flight.
pub(crate) const MAX_HINTS: u16 = 0;

/// The entry of a request, which no kernel queue receives.
#[derive(Clone, Debug)]
pub(crate) struct Entry;

impl Entry {
    /// Returns a read at a position of a file.
    pub(crate) fn read(_file: DiskFile, _vectors: &[iovec], _position: u64) -> Self {
        Self
    }

    /// Returns a write at a position of a file.
    pub(crate) fn write(
        _file: DiskFile,
        _vectors: &[iovec],
        _position: u64,
        _is_durable: bool,
    ) -> Self {
        Self
    }

    /// Returns a write of a page at a position of a file.
    pub(crate) fn write_page(_file: DiskFile, _page: &[u8], _position: u64) -> Self {
        Self
    }

    /// Returns a request that replaces a range of a file with zeros.
    pub(crate) fn clear(
        _file: DiskFile,
        _position: u64,
        _size: ByteSize,
        _clearing: Clearing,
    ) -> Self {
        Self
    }

    /// Returns a sync of the data of a file.
    pub(crate) fn sync(_file: DiskFile) -> Self {
        Self
    }

    /// Returns the entry with the index of its slot.
    pub(crate) fn for_slot(self, _index: usize) -> Self {
        self
    }
}

/// The queues of a ring. No value of this type exists.
#[derive(Debug)]
pub(crate) struct KernelQueues(Infallible);

/// The result of a request. No value of this type exists.
#[derive(Debug)]
pub(crate) struct Completion {
    /// The user data of the request.
    pub(crate) user_data: u64,
    /// Proves that no value exists.
    never: Infallible,
}

impl Completion {
    /// Returns the number of bytes, or the error.
    pub(crate) fn outcome(&self) -> io::Result<u32> {
        match self.never {}
    }
}

impl KernelQueues {
    /// Returns whether the kernel has not accepted all requests yet.
    pub(crate) fn has_waiting(&self) -> bool {
        match self.0 {}
    }

    /// Adds a request.
    ///
    /// # Safety
    ///
    /// No caller exists.
    #[expect(unsafe_code, reason = "the function has a safety contract on Linux")]
    pub(crate) unsafe fn push(&mut self, _entry: &Entry) -> bool {
        match self.0 {}
    }

    /// Adds a hint that a range of a file will be read soon.
    pub(crate) fn push_hint(&mut self, _file: DiskFile, _positions: &Range<u64>) {
        match self.0 {}
    }

    /// Passes all waiting requests to the kernel.
    pub(crate) fn submit(&self) -> io::Result<()> {
        match self.0 {}
    }

    /// Takes the next result of a request.
    pub(crate) fn next_completion(&mut self) -> Option<Completion> {
        match self.0 {}
    }
}

impl AsFd for KernelQueues {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match self.0 {}
    }
}

/// The source of the rings of a VM, which never has any on this system.
#[derive(Debug)]
pub struct RingSupply(());

impl RingSupply {
    /// Returns a supply without rings.
    #[must_use]
    pub fn until_confinement() -> Self {
        Self(())
    }

    /// Returns a supply without rings. This system has no ring server, so a confined VM cannot
    /// connect to further programs, and there is no file that reports the end of the server.
    ///
    /// # Errors
    ///
    /// Never.
    pub fn with_server(_types: SocketTypes) -> io::Result<(Self, Option<OwnedFd>)> {
        Ok((Self(()), None))
    }

    /// Confines the calling thread, which is the control thread of the VM.
    ///
    /// # Errors
    ///
    /// Fails if the confinement fails.
    pub fn confine(&self, confinement: &Confinement) -> Result<(), ConfinementError> {
        confinement.apply()
    }

    /// Returns a supply without rings for a child of the VM.
    ///
    /// # Errors
    ///
    /// Never.
    pub fn for_child(&self) -> io::Result<Self> {
        Ok(Self(()))
    }

    /// Returns nothing, because there is no ring server.
    #[must_use]
    pub fn socket(&self) -> Option<BorrowedFd<'_>> {
        None
    }

    /// Returns false.
    pub(crate) fn has_rings(&self) -> bool {
        false
    }

    /// Fails, because this system has no rings.
    pub(crate) fn create(&self, _files: &[BorrowedFd<'_>], _size: u16) -> io::Result<KernelQueues> {
        Err(ErrorKind::Unsupported.into())
    }

    /// Fails, because the sockets of disk servers require Linux.
    pub(crate) fn connect(&self, _directory: BorrowedFd<'_>, _name: &OsStr) -> io::Result<OwnedFd> {
        Err(ErrorKind::Unsupported.into())
    }

    /// Fails, because vhost-user devices require Linux.
    ///
    /// # Errors
    ///
    /// Always.
    pub fn connect_to_stream(
        &self,
        _directory: BorrowedFd<'_>,
        _name: &OsStr,
    ) -> io::Result<OwnedFd> {
        Err(ErrorKind::Unsupported.into())
    }
}
