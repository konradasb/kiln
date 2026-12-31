//! The end of another process, as an event of an open file.

use std::io;
use std::os::fd::OwnedFd;

use rustix::process::Pid;

/// Returns a file that becomes readable when a process ends. Returns `None` if the process does not
/// exist any more. On macOS, this includes a process that has ended, but for which its parent has
/// not waited yet. On Linux, the file is then readable at once.
///
/// # Errors
///
/// Fails if this process has too many open files.
pub fn end_of(process: Pid) -> io::Result<Option<OwnedFd>> {
    match watch(process) {
        Ok(end) => Ok(Some(end)),
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Does the work of [`end_of`]. The error for a process that has ended is `ESRCH`.
#[cfg(target_os = "linux")]
fn watch(process: Pid) -> io::Result<OwnedFd> {
    use rustix::process::{PidfdFlags, pidfd_open};

    Ok(pidfd_open(process, PidfdFlags::empty())?)
}

/// Does the work of [`end_of`]. The error for a process that has ended is `ESRCH`.
#[cfg(target_os = "macos")]
fn watch(process: Pid) -> io::Result<OwnedFd> {
    use nix::errno::Errno;
    use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};

    let queue = Kqueue::new()?;
    let end = KEvent::new(
        usize::try_from(process.as_raw_pid()).map_err(|_| Errno::ESRCH)?,
        EventFilter::EVFILT_PROC,
        EvFlags::EV_ADD,
        FilterFlag::NOTE_EXIT,
        0,
        0,
    );
    queue.kevent(&[end], &mut [], None)?;
    Ok(queue.into())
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
