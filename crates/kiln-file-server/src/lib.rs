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
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]
#![cfg_attr(
    not(target_os = "linux"),
    expect(
        dead_code,
        unused_imports,
        reason = "only the server uses a part of the protocol"
    )
)]

mod connection;
mod frame;
#[cfg(target_os = "linux")]
mod frame_reader;
mod fuse;
mod open_file;
#[cfg_attr(not(target_os = "linux"), path = "process/absent.rs")]
#[cfg_attr(target_os = "linux", expect(unsafe_code, reason = "a fork is unsafe"))]
mod process;
mod saved;
#[cfg(target_os = "linux")]
mod server;
#[cfg_attr(not(target_os = "linux"), path = "starter/absent.rs")]
mod starter;

pub use connection::Connection;
pub use frame::{
    ERROR_REPLY_SIZE, FrameHeader, MAX_CONTENT, MAX_REQUEST, REQUEST_HEADER_SIZE, ReplyHeader,
    io_error_reply,
};
pub use open_file::{Direction, FileGrant, FileReply, FileTransfer, FileUse};
pub use saved::SavedFiles;
#[cfg(target_os = "linux")]
pub use server::serve_unconfined;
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
