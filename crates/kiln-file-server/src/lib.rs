//! FUSE server for host directories, in a confined process.
//!
//! A guest mounts a host directory with virtio-fs, which transports FUSE requests. The device in
//! the VMM only copies the requests to a socket and the replies back. This server executes them in
//! a separate process.
//!
//! The usual server, virtiofsd, maps the guest memory. This requires shared memory, which excludes
//! live forks, lazy restores and huge pages. This server never accesses the guest memory, at the
//! cost of two additional copies of the data.
#![deny(unsafe_code)]
#![cfg(target_os = "linux")]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod connection;
mod frame;
mod frame_reader;
mod fuse;
mod open_file;
#[expect(unsafe_code, reason = "a fork is unsafe")]
mod process;
mod saved;
mod server;
mod starter;

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

pub use connection::Connection;
pub use frame::{
    ERROR_REPLY_SIZE, FrameHeader, MAX_CONTENT, MAX_REQUEST, REQUEST_HEADER_SIZE, ReplyHeader,
    io_error_reply,
};
pub use open_file::{Direction, FileGrant, FileReply, FileTransfer, FileUse};
pub use saved::SavedFiles;
use server::{Privileges, Server};
pub use starter::ServerStarter;

/// The access of a guest to a shared directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    /// Read files and list directories.
    ReadOnly,
    /// Change, create and remove files too.
    ReadWrite,
}

/// Whether a guest can use extended attributes in a shared directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExtendedAttributes {
    /// The guest sends no requests for them after the first.
    Unsupported,
    /// The guest looks for the capabilities of each file that it writes to, which takes an
    /// additional request.
    Supported,
}

/// The privileges of a server in tests. It keeps few descriptors, so that it often reopens files.
const TEST_PRIVILEGES: Privileges = Privileges {
    max_descriptors: 4,
    max_open_files: usize::MAX,
    can_change_owners: true,
};

/// Serves a directory in the calling thread without confinement, until the other end of the socket
/// is closed. This function is for tests. Use [`Connection::start_server`] for guests.
///
/// # Errors
///
/// Fails if the other end violates the protocol, or the socket fails.
pub fn serve_unconfined(
    directory: OwnedFd,
    access: Access,
    extended_attributes: ExtendedAttributes,
    socket: &UnixStream,
) -> io::Result<()> {
    Server::new(directory, access, extended_attributes, TEST_PRIVILEGES)
        .serve(socket, |_, _| Err(io::ErrorKind::Unsupported.into()))
}
