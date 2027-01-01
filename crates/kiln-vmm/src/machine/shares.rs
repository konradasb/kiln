//! The file servers of the shared directories.
//!
//! Each shared directory has a file server in a separate process (`kiln-file-server`), which is
//! forked from this one. The servers are started before the allocation of the guest memory, or
//! while the memory is excluded from forks. Otherwise the memory would become copy-on-write, and
//! the first write of the guest to each page would cause a page fault. The server of a directory
//! that is added to a running machine is a fork of another process, the starter.

use std::io::{self, ErrorKind};
use std::os::fd::{BorrowedFd, OwnedFd};
use std::sync::Arc;

use kiln_event_loop::Worker;
use kiln_file_server::{
    Access, Connection, ExtendedAttributes, SavedFiles, ServerForks, ServerStarter,
};
use kiln_shared_directory::SharedDirectory;
use kiln_spec::{ShareSpec, VmSpec};
use kiln_units::ByteSize;
use rustix::fs::{Mode, OFlags, open};

use super::MachineError;
use super::passed_files::{PassedFiles, Use};
use crate::open_files::guest_descriptors;

/// The maximum size of the saved nodes of all shared directories. The state of a VM is limited to
/// 256 MiB, and the other half is for the open files and all other devices.
const MAX_NODES_SIZE: ByteSize = ByteSize::from_mib(128);

/// The maximum size of the saved nodes of one shared directory. The VM is paused while they are
/// saved.
const MAX_NODES_SIZE_OF_ONE: ByteSize = ByteSize::from_mib(64);

/// Starts a file server for each shared directory, in the order of the spec. The servers are ready
/// only after [`restore_files`]. `end_of_vms` becomes readable when the processes of this VM and of
/// all its forks have ended.
///
/// # Errors
///
/// Fails if a directory cannot be opened, or if the host cannot create a process.
pub(super) fn start_servers(
    spec: &VmSpec,
    passed: &PassedFiles,
    end_of_vms: Option<BorrowedFd<'_>>,
) -> Result<Vec<Connection>, MachineError> {
    let forks = forks_of_servers(spec);
    let servers = spec.shares.iter().map(|share| {
        let directory = open_directory(share, passed);
        let (access, attributes) = permissions(share);
        directory
            .and_then(|directory| {
                Connection::start_server(&directory, access, attributes, forks, end_of_vms)
            })
            .map_err(|source| error_of(share, source))
    });
    servers.collect()
}

/// Returns whether the file servers of a VM can fork themselves. Only the fork of a VM needs this.
pub(super) fn forks_of_servers(spec: &VmSpec) -> ServerForks {
    if spec.lifecycle.forkable {
        ServerForks::Allowed
    } else {
        ServerForks::Refused
    }
}

/// Starts a file server for a directory that a client has opened, and waits until the server is
/// ready. The machine may be running.
///
/// # Errors
///
/// Fails if the client has opened the directory for another access than that in the spec, or if the
/// host cannot create or confine a process.
pub(super) fn start_added_server(
    share: &ShareSpec,
    directory: &OwnedFd,
    starter: &ServerStarter,
) -> Result<Connection, MachineError> {
    let (access, attributes) = permissions(share);
    let start = || {
        let server = starter.start_server(directory, access, attributes)?;
        server.restore(None)?;
        Ok(server)
    };
    start().map_err(|source| error_of(share, source))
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
    let tag = share.tag.as_deref().unwrap_or_default();
    SharedDirectory::new(worker, tag, server, guest_descriptors())
}

/// Returns the state of each file server of a machine at rest.
///
/// # Errors
///
/// Fails if a server does not respond in time.
pub(super) fn save_files(
    spec: &VmSpec,
    devices: &[Arc<SharedDirectory>],
) -> Result<Vec<SavedFiles>, MachineError> {
    let max_size = max_nodes_size(devices.len());
    for_each(spec, devices, |device| device.save_files(max_size))
}

/// Returns the maximum size of the saved nodes of each shared directory, for this number of
/// directories.
fn max_nodes_size(directories: usize) -> ByteSize {
    let share = MAX_NODES_SIZE.as_usize().checked_div(directories);
    let share = share.map_or(MAX_NODES_SIZE, ByteSize::from_usize);
    share.min(MAX_NODES_SIZE_OF_ONE)
}

/// Calls a function for each shared directory of a machine at rest, for example
/// [`SharedDirectory::fork_server`].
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

/// Returns what the guest may do with a shared directory.
fn permissions(share: &ShareSpec) -> (Access, ExtendedAttributes) {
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
    (access, extended_attributes)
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
        // macOS returns the last one if the server exits during a write.
        ErrorKind::UnexpectedEof
        | ErrorKind::BrokenPipe
        | ErrorKind::ConnectionReset
        | ErrorKind::NotConnected => io::Error::other("its file server has exited"),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nodes_of_all_directories_fit_into_a_state() {
        assert_eq!(max_nodes_size(0), MAX_NODES_SIZE_OF_ONE);
        assert_eq!(max_nodes_size(2), MAX_NODES_SIZE_OF_ONE);
        for directories in 1..100 {
            let size = max_nodes_size(directories).as_usize();
            assert!(size > 0);
            assert!(size * directories <= MAX_NODES_SIZE.as_usize());
        }
    }

    #[test]
    fn an_error_names_the_exit_of_the_file_server() {
        let share: ShareSpec = serde_json::from_str(r#"{"path": "/srv"}"#).unwrap();
        for kind in [
            ErrorKind::UnexpectedEof,
            ErrorKind::BrokenPipe,
            ErrorKind::ConnectionReset,
            ErrorKind::NotConnected,
        ] {
            let error = error_of(&share, kind.into());
            let MachineError::Share { source, .. } = error else {
                panic!("{error:?}");
            };
            assert_eq!(source.to_string(), "its file server has exited");
        }
    }
}
