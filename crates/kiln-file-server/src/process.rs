//! The processes of the servers, and of their starter.
//!
//! A process is a fork of the VMM and not a separate program, so it also works in a jail without
//! programs. It must be forked before the guest runs. The servers of directories that are added
//! later are therefore forks of the [starter]. A server drops all unnecessary
//! privileges before it handles the first request.

use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;

use kiln_confinement::{Confinement, FileAccess, PathRulesSupport, ThreadKind, path_rules_support};
use kiln_fork::SharedOpenFiles;
use rustix::fs::Mode;
use rustix::io::Errno;
use rustix::process::{
    Pid, Resource, Rlimit, chroot, fchdir, geteuid, getrlimit, setrlimit, setsid, umask,
};
use rustix::stdio::{dup2_stdin, dup2_stdout};
use rustix::thread::{CapabilitySet, CapabilitySets, capabilities, set_capabilities, set_name};

use crate::server::{Privileges, Server};
use crate::starter;
use crate::{Access, ExtendedAttributes};

/// The capabilities of a server that runs as root. It serves files of any owner, and assigns new
/// files to the user who creates them in the guest.
const NEEDED: CapabilitySet = CapabilitySet::CHOWN
    .union(CapabilitySet::DAC_OVERRIDE)
    .union(CapabilitySet::FOWNER);

/// The maximum number of `O_PATH` descriptors that a server keeps open.
const MAX_DESCRIPTORS: usize = 16 << 10;

/// The number of descriptors that neither names nor open files of the guest use. A server needs a
/// few for each request, and for the sockets of a snapshot or a fork.
const RESERVED_DESCRIPTORS: usize = 16;

/// Whether this process can confine a server to its directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Barrier {
    /// With `chroot`, Landlock or both.
    Available,
    /// With neither. A guest that takes over the server could then open all files of the user.
    Missing,
}

impl Barrier {
    /// Returns the value for this process.
    ///
    /// # Errors
    ///
    /// Fails if the host does not report the capabilities of this process.
    pub(crate) fn of_this_process() -> io::Result<Self> {
        let effective = capabilities(None)?.effective;
        Ok(Self::with(effective, path_rules_support()))
    }

    /// Returns the value for a process with these capabilities on a host with this support.
    fn with(effective: CapabilitySet, rules: PathRulesSupport) -> Self {
        if effective.contains(CapabilitySet::SYS_CHROOT) || rules != PathRulesSupport::Missing {
            Self::Available
        } else {
            Self::Missing
        }
    }

    /// Fails if a server cannot be confined.
    pub(crate) fn require(self) -> io::Result<()> {
        match self {
            Self::Available => Ok(()),
            Self::Missing => Err(io::Error::new(
                ErrorKind::Unsupported,
                "the host has no Landlock, so Kiln cannot confine the file server to the directory",
            )),
        }
    }
}

/// Starts a server for a directory in a new process, which exits when the other end of the socket
/// is closed. `detached` contains the privileges of this process if it is already detached from the
/// VM. Returns the ID of the process.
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
    detached: Option<Privileges>,
) -> io::Result<Pid> {
    let kept = [directory.as_raw_fd(), socket.as_raw_fd()];
    let main = || {
        let serve = || -> io::Result<()> {
            let directory = directory.try_clone()?;
            let privileges = detached.map_or_else(detach, Ok)?;
            replace_input_and_output(&directory)?;
            confine(&directory, access)?;
            let mut server = Server::new(directory, access, extended_attributes, privileges);
            server.serve(socket, fork)
        };
        exit_code(serve())
    };
    // SAFETY: the child uses only the two descriptors in `kept`, and no value of another thread. It
    // also allocates memory and writes to the log, which is possible after the check of the caller.
    unsafe { kiln_fork::fork(&kept, main) }
}

/// Starts the starter in a new process, which exits when the other end of the socket is closed.
///
/// # Errors
///
/// Fails if the host refuses to fork, or if the program has not [allowed
/// forks](kiln_fork::allow_forks_with_threads) and has several threads.
pub(crate) fn start_starter(socket: UnixStream, barrier: Barrier) -> io::Result<()> {
    kiln_fork::check_threads()?;
    let kept = [socket.as_raw_fd()];
    // The child must own the only copy of the socket, or the VM could not detect that it is closed.
    let main = move || {
        let serve = || -> io::Result<()> {
            // The servers inherit the name.
            set_name(c"kiln-shares")?;
            let privileges = detach()?;
            let open_files = SharedOpenFiles::raise_limit()?;
            let (unconnected, _) = UnixStream::pair()?;
            replace_input_and_output(&unconnected)?;
            drop_capabilities(NEEDED.union(CapabilitySet::SYS_CHROOT))?;
            Confinement::new(ThreadKind::FileServerStarter)?.apply()?;
            starter::serve(socket, barrier, privileges, open_files)
        };
        exit_code(serve())
    };
    // SAFETY: the child uses only the descriptor in `kept`, and no value of another thread. It also
    // allocates memory and writes to the log, which is possible after the check above.
    unsafe { kiln_fork::fork(&kept, main) }?;
    Ok(())
}

/// Forks a server for the child of a VM. The new process serves `socket`.
fn fork(server: &mut Server, socket: &UnixStream) -> io::Result<()> {
    let mut kept = server.descriptors();
    kept.push(socket.as_raw_fd());
    let main = || {
        server.separate();
        exit_code(server.serve(socket, fork))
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
fn detach() -> io::Result<Privileges> {
    // Signals from the terminal are for the VM. The server still handles its last requests.
    setsid()?;
    // The servers of forked VMs have no parent that waits for them.
    kiln_fork::forget_children()?;
    // The guest applies its own umask.
    umask(Mode::empty());
    let limit = getrlimit(Resource::Nofile).maximum;
    let limit = Rlimit {
        current: limit,
        maximum: limit,
    };
    setrlimit(Resource::Nofile, limit)?;
    let limit = limit.current.and_then(|limit| usize::try_from(limit).ok());
    let limit = limit.unwrap_or(usize::MAX);
    // The other half of the descriptors is for the open files of the guest.
    let max_descriptors = MAX_DESCRIPTORS.min(limit / 2);
    let others = max_descriptors.saturating_add(RESERVED_DESCRIPTORS);
    Ok(Privileges {
        max_descriptors,
        max_open_files: limit.saturating_sub(others),
        can_change_owners: geteuid().is_root(),
    })
}

/// Replaces standard input and output, which this process does not use, with its own file. Other
/// programs may wait until all copies of the VM's input and output are closed.
fn replace_input_and_output(own: &impl AsFd) -> io::Result<()> {
    dup2_stdin(own)?;
    dup2_stdout(own)?;
    Ok(())
}

/// Confines this process to the shared directory.
fn confine(directory: &OwnedFd, access: Access) -> io::Result<()> {
    enter(directory)?;
    drop_capabilities(NEEDED)?;
    let access = match access {
        Access::ReadOnly => FileAccess::ReadOnly,
        Access::ReadWrite => FileAccess::ReadWrite,
    };
    let confinement = Confinement::new(ThreadKind::FileServer)?;
    confinement
        .allow_files(access, directory.as_fd())?
        .apply()?;
    Ok(())
}

/// Makes the shared directory the root directory. Without the privilege to do so, only Landlock
/// prevents access to the files outside.
fn enter(directory: &OwnedFd) -> io::Result<()> {
    fchdir(directory)?;
    match chroot(c".") {
        Ok(()) | Err(Errno::PERM) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Drops all capabilities except the needed ones.
fn drop_capabilities(needed: CapabilitySet) -> io::Result<()> {
    let current = capabilities(None)?;
    let kept = current.permitted.intersection(needed);
    set_capabilities(
        None,
        CapabilitySets {
            effective: kept,
            permitted: kept,
            inheritable: CapabilitySet::empty(),
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_requires_chroot_or_landlock() {
        let (none, root) = (CapabilitySet::empty(), CapabilitySet::SYS_CHROOT);
        for support in [PathRulesSupport::Full, PathRulesSupport::Partial] {
            Barrier::with(none, support).require().unwrap();
        }
        let missing = PathRulesSupport::Missing;
        Barrier::with(root, missing).require().unwrap();
        let error = Barrier::with(none, missing).require().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsupported);
    }
}
