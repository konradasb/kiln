//! The process of a server on Linux: its confinement, its limit of open files and its end.

use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};

use kiln_confinement::{Confinement, FileAccess, PathRulesSupport, ThreadKind, path_rules_support};
use rustix::io::Errno;
use rustix::process::{
    Pid, PidfdFlags, Resource, Rlimit, chroot, fchdir, getrlimit, pidfd_open, setrlimit,
};
use rustix::thread::{CapabilitySet, CapabilitySets, capabilities, set_capabilities, set_name};

use crate::Access;

/// The capabilities of a server that runs as root. It serves files of any owner, and assigns new
/// files to the user who creates them in the guest.
const NEEDED: CapabilitySet = CapabilitySet::CHOWN
    .union(CapabilitySet::DAC_OVERRIDE)
    .union(CapabilitySet::FOWNER);

/// The maximum number of files to which a server keeps a reference.
pub(crate) const MAX_DESCRIPTORS: usize = 16 << 10;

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

/// Raises the limit of open files of this process to the maximum that the host permits. Returns the
/// new limit.
pub(crate) fn raise_open_file_limit() -> io::Result<usize> {
    let limit = getrlimit(Resource::Nofile).maximum;
    let limit = Rlimit {
        current: limit,
        maximum: limit,
    };
    setrlimit(Resource::Nofile, limit)?;
    let limit = limit.current.and_then(|limit| usize::try_from(limit).ok());
    Ok(limit.unwrap_or(usize::MAX))
}

/// Returns a file that becomes readable when a process exits. Returns `None` if it has exited
/// already.
pub(crate) fn end_of(process: Pid) -> io::Result<Option<OwnedFd>> {
    match pidfd_open(process, PidfdFlags::empty()) {
        Ok(process) => Ok(Some(process)),
        Err(Errno::SRCH) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Confines the starter of file servers.
pub(crate) fn confine_starter() -> io::Result<()> {
    // The servers inherit the name.
    set_name(c"kiln-shares")?;
    drop_capabilities(NEEDED.union(CapabilitySet::SYS_CHROOT))?;
    Ok(Confinement::new(ThreadKind::FileServerStarter)?.apply()?)
}

/// Confines this process to the shared directory.
pub(crate) fn confine(directory: &OwnedFd, access: Access) -> io::Result<()> {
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
