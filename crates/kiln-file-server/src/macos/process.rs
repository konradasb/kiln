//! The process of a server on macOS: its confinement, its limit of open files and its end.
#![expect(clippy::unnecessary_wraps, reason = "the functions of Linux can fail")]

use std::io;
use std::os::fd::{AsFd, OwnedFd};

use kiln_confinement::{Confinement, FileAccess, ThreadKind};
use rustix::io::Errno;
use rustix::process::{Pid, Resource, Rlimit, getrlimit, setrlimit};

use super::system_calls;
use crate::Access;

/// The maximum number of files to which a server keeps a reference. The limit of open files of
/// macOS applies to all processes together, and is 122,880 on a Mac with 16 GiB of memory.
pub(crate) const MAX_DESCRIPTORS: usize = 4 << 10;

/// The maximum number of open files of a server.
const MAX_OPEN_FILES: u64 = 16 << 10;

/// The means to confine a server to its directory: a sandbox profile, which every version of macOS
/// has.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Barrier;

impl Barrier {
    /// Returns the value for this process.
    ///
    /// # Errors
    ///
    /// Never fails, unlike on Linux.
    pub(crate) fn of_this_process() -> io::Result<Self> {
        Ok(Self)
    }

    /// Does nothing, because a server can always be confined.
    #[expect(
        clippy::unused_self,
        reason = "the result depends on the host on Linux"
    )]
    pub(crate) fn require(self) -> io::Result<()> {
        Ok(())
    }
}

/// Raises the limit of open files of this process. Returns the new limit.
pub(crate) fn raise_open_file_limit() -> io::Result<usize> {
    let limit = getrlimit(Resource::Nofile);
    let raised = limit.maximum.unwrap_or(MAX_OPEN_FILES).min(MAX_OPEN_FILES);
    let current = Some(raised);
    setrlimit(Resource::Nofile, Rlimit { current, ..limit })?;
    Ok(usize::try_from(raised).unwrap_or(usize::MAX))
}

/// Returns a file that becomes readable when a process exits. Returns `None` if it has exited
/// already.
pub(crate) fn end_of(process: Pid) -> io::Result<Option<OwnedFd>> {
    match system_calls::watch_process(process) {
        Ok(queue) => Ok(Some(queue)),
        Err(Errno::SRCH) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Does nothing. This system allows a process only one profile, and the starter would pass its own
/// to the servers, which could not install theirs then.
pub(crate) fn confine_starter() -> io::Result<()> {
    Ok(())
}

/// Confines this process to the shared directory.
pub(crate) fn confine(directory: &OwnedFd, access: Access) -> io::Result<()> {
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

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::Duration;

    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    use super::*;

    #[test]
    fn the_end_of_a_process_is_an_event() {
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        let process = Pid::from_child(&child);
        let end = end_of(process).unwrap().unwrap();
        let has_ended = |timeout| {
            let timeout = Timespec::try_from(timeout).unwrap();
            poll(&mut [PollFd::new(&end, PollFlags::IN)], Some(&timeout)).unwrap() == 1
        };
        assert!(!has_ended(Duration::ZERO));
        child.kill().unwrap();
        assert!(has_ended(Duration::from_secs(10)));
        child.wait().unwrap();
        assert!(end_of(process).unwrap().is_none());
    }
}
