//! The processes of the servers, and of their starter.
//!
//! A process is a fork of the VMM and not a separate program, so it also works in a jail without
//! programs. It must be forked before the guest runs. The servers of directories that are added
//! later are therefore forks of the [starter]. A server drops all unnecessary
//! privileges before it handles the first request.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;

use kiln_confinement::ThreadKind;
use kiln_fork::SharedOpenFiles;
use rustix::fs::Mode;
use rustix::io::Errno;
use rustix::process::{Pid, geteuid, setsid, umask};
use rustix::stdio::{dup2_stdin, dup2_stdout};

use crate::server::{Fork, Privileges, Server};
use crate::system::{self, Barrier};
use crate::{Access, ExtendedAttributes, ServerForks, starter};

/// The number of descriptors that neither names nor open files of the guest use. A server needs a
/// few for each request, for the sockets of a snapshot or a fork, and for the listings.
const RESERVED_DESCRIPTORS: usize = 16 + system::MAX_LISTING_DESCRIPTORS;

/// The process that forks a new server.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Origin {
    /// The process of the VM, whose servers fork themselves or not.
    Vm(ServerForks),
    /// The starter, which is already detached from the VM, and whose servers have these privileges.
    Starter(Privileges),
}

/// Starts a server for a directory in a new process, which exits when the other end of the socket
/// is closed, or when `end_of_vms` is readable. Returns the ID of the process.
///
/// The caller must check that a [`Barrier`] exists, and that the process can be forked with
/// [`kiln_fork::check_threads`].
///
/// # Errors
///
/// Fails if the host refuses to fork.
pub(crate) fn start(
    directory: &OwnedFd,
    access: Access,
    extended_attributes: ExtendedAttributes,
    socket: &UnixStream,
    end_of_vms: Option<BorrowedFd<'_>>,
    origin: Origin,
) -> io::Result<Pid> {
    let end = end_of_vms.as_ref().map(AsRawFd::as_raw_fd);
    let kept = [directory.as_raw_fd(), socket.as_raw_fd()];
    let kept: Vec<_> = kept.into_iter().chain(end).collect();
    let main = || {
        let serve = || -> io::Result<()> {
            let directory = directory.try_clone()?;
            let privileges = match origin {
                Origin::Vm(forks) => detach(forks)?,
                Origin::Starter(privileges) => privileges,
            };
            replace_input_and_output(&directory)?;
            system::confine(&directory, access, kind_of(privileges.forks))?;
            let mut server = Server::new(directory, access, extended_attributes, privileges);
            server.serve(socket, end_of_vms, fork_of(privileges.forks))
        };
        exit_code(serve())
    };
    // SAFETY: the child uses only the descriptors in `kept`, and no value of another thread. It
    // also allocates memory and writes to the log, which is possible after the check of the caller.
    unsafe { kiln_fork::fork(&kept, main) }
}

/// Starts the starter in a new process, which exits when the other end of the socket is closed, or
/// when `end_of_vms` is readable.
///
/// # Errors
///
/// Fails if the host refuses to fork, or if the program has not [allowed
/// forks](kiln_fork::allow_forks_with_threads) and has several threads.
pub(crate) fn start_starter(
    socket: UnixStream,
    end_of_vms: Option<OwnedFd>,
    barrier: Barrier,
    forks: ServerForks,
) -> io::Result<()> {
    kiln_fork::check_threads()?;
    let end = end_of_vms.as_ref().map(AsRawFd::as_raw_fd);
    let kept: Vec<_> = [socket.as_raw_fd()].into_iter().chain(end).collect();
    // The child must own the only copy of the socket, or the VM could not detect that it is closed.
    let main = move || {
        let serve = || -> io::Result<()> {
            let privileges = detach(forks)?;
            let open_files = SharedOpenFiles::raise_limit()?;
            let (unconnected, _) = UnixStream::pair()?;
            replace_input_and_output(&unconnected)?;
            system::confine_starter()?;
            starter::serve(socket, end_of_vms, barrier, privileges, open_files)
        };
        exit_code(serve())
    };
    // SAFETY: the child uses only the descriptors in `kept`, and no value of another thread. It
    // also allocates memory and writes to the log, which is possible after the check above.
    unsafe { kiln_fork::fork(&kept, main) }?;
    Ok(())
}

/// Returns the kind of the only thread of a server.
fn kind_of(forks: ServerForks) -> ThreadKind {
    match forks {
        ServerForks::Allowed => ThreadKind::ForkingFileServer,
        ServerForks::Refused => ThreadKind::FileServer,
    }
}

/// Returns the function that forks a server.
fn fork_of(forks: ServerForks) -> Fork {
    match forks {
        ServerForks::Allowed => fork,
        ServerForks::Refused => |_, _, _| Err(Errno::PERM.into()),
    }
}

/// Forks a server for the child of a VM. The new process serves `socket`.
fn fork(
    server: &mut Server,
    socket: &UnixStream,
    end_of_vms: Option<BorrowedFd<'_>>,
) -> io::Result<()> {
    let mut kept: Vec<_> = server.descriptors().into_iter().collect();
    kept.push(socket.as_raw_fd());
    kept.extend(end_of_vms.as_ref().map(AsRawFd::as_raw_fd));
    let main = || {
        server.separate();
        exit_code(server.serve(socket, end_of_vms, fork))
    };
    // SAFETY: `kept` contains every descriptor of the server except its socket and that for the
    // reply, which the child does not use. A server has only one thread.
    unsafe { kiln_fork::fork(&kept, main) }?;
    Ok(())
}

/// Returns the exit code of a server.
fn exit_code(result: io::Result<()>) -> u8 {
    match result {
        Ok(()) => 0,
        Err(error) => {
            log::error!("the server of a shared directory has failed: {error}");
            1
        }
    }
}

/// Detaches this process from that of the VM. Returns the privileges of the server, which a
/// confined process can no longer determine.
fn detach(forks: ServerForks) -> io::Result<Privileges> {
    // Signals from the terminal are for the VM. The server still handles its last requests.
    setsid()?;
    // The servers of forked VMs have no parent that waits for them.
    kiln_fork::forget_children()?;
    // The guest applies its own umask.
    umask(Mode::empty());
    let limit = system::raise_open_file_limit()?;
    // The other half of the descriptors is for the open files of the guest.
    let max_descriptors = system::MAX_DESCRIPTORS.min(limit / 2);
    let others = max_descriptors.saturating_add(RESERVED_DESCRIPTORS);
    Ok(Privileges {
        max_descriptors,
        max_open_files: limit.saturating_sub(others),
        can_change_owners: geteuid().is_root(),
        forks,
    })
}

/// Replaces standard input and output, which this process does not use, with its own file. Other
/// programs may wait until all copies of the VM's input and output are closed.
fn replace_input_and_output(own: &impl AsFd) -> io::Result<()> {
    dup2_stdin(own)?;
    dup2_stdout(own)?;
    Ok(())
}
