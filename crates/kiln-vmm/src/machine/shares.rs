//! The file servers of the shared directories.
//!
//! Each shared directory has a file server in a separate process (`kiln-file-server`), which is
//! forked from this one. The servers are started before the allocation of the guest memory, or
//! while the memory is excluded from forks. Otherwise the memory would become copy-on-write, and
//! the first write of the guest to each page would cause a page fault.

use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;
use std::sync::Arc;

use kiln_event_loop::Worker;
use kiln_file_server::{Access, Connection, ExtendedAttributes, SavedFiles};
use kiln_shared_directory::SharedDirectory;
use kiln_spec::{ShareSpec, VmSpec};
use rustix::fs::{Mode, OFlags, open};

use super::MachineError;
use super::passed_files::{PassedFiles, Use};

/// Starts a file server for each shared directory, in the order of the spec. The servers are ready
/// only after [`restore_files`].
///
/// # Errors
///
/// Fails if a directory cannot be opened, or if the host cannot create a process.
pub(super) fn start_servers(
    spec: &VmSpec,
    passed: &PassedFiles,
) -> Result<Vec<Connection>, MachineError> {
    let servers = spec.shares.iter().map(|share| {
        let directory = open_directory(share, passed);
        let access = if share.read_only {
            Access::ReadOnly
        } else {
            Access::ReadWrite
        };
        let extended_attributes = if share.extended_attributes {
            ExtendedAttributes::Supported
        } else {
            ExtendedAttributes::Unsupported
        };
        directory
            .and_then(|directory| Connection::start_server(&directory, access, extended_attributes))
            .map_err(|source| error_of(share, source))
    });
    servers.collect()
}

/// Restores the open files of the guest in each server, and waits until all servers are ready. For
/// a boot, `saved` is empty.
///
/// # Errors
///
/// Fails if a server has exited, or if a saved state is invalid.
pub(super) fn restore_files(
    spec: &VmSpec,
    servers: &[Connection],
    saved: &[SavedFiles],
) -> Result<(), MachineError> {
    for (position, (share, server)) in spec.shares.iter().zip(servers).enumerate() {
        server
            .restore(saved.get(position))
            .map_err(|source| error_of(share, source))?;
    }
    Ok(())
}

/// Creates the device for a shared directory.
pub(super) fn device(
    share: &ShareSpec,
    server: Connection,
    worker: Arc<Worker>,
) -> SharedDirectory {
    SharedDirectory::new(worker, share.tag.as_deref().unwrap_or_default(), server)
}

/// Calls a function for each shared directory of a machine at rest, for example
/// [`SharedDirectory::save_files`].
///
/// # Errors
///
/// Fails if the function fails.
pub(super) fn for_each<T>(
    spec: &VmSpec,
    devices: &[Arc<SharedDirectory>],
    call: impl Fn(&SharedDirectory) -> io::Result<T>,
) -> Result<Vec<T>, MachineError> {
    let shares = spec.shares.iter().zip(devices);
    let results = shares.map(|(share, device)| {
        let result = call(device);
        result.map_err(|source| error_of(share, source))
    });
    results.collect()
}

/// Opens a directory for its file server.
fn open_directory(share: &ShareSpec, passed: &PassedFiles) -> io::Result<OwnedFd> {
    let path = passed.reopenable(&share.path, Use::Read)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    Ok(open(&*path, flags, Mode::empty())?)
}

/// Returns the error for a shared directory.
fn error_of(share: &ShareSpec, source: io::Error) -> MachineError {
    let source = match source.kind() {
        ErrorKind::UnexpectedEof | ErrorKind::BrokenPipe | ErrorKind::ConnectionReset => {
            io::Error::other("its file server has exited")
        }
        ErrorKind::TimedOut => io::Error::other(
            "its file server has not responded in time; the file system of the host may be slow",
        ),
        _ => source,
    };
    MachineError::Share {
        tag: share.tag.clone().unwrap_or_default(),
        path: share.path.clone(),
        source,
    }
}
