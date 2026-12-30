//! The confinement of the process on macOS, and the observation of its end.
//!
//! macOS enforces no limit for the memory of a process: it applies such a limit to the address
//! space, of which the allocator of the system reserves hundreds of gigabytes in advance. The
//! parent process therefore checks the memory in use. macOS also sends no signal for the end of the
//! parent, so a thread waits for it.

#[expect(unsafe_code, reason = "no safe library has these system calls")]
mod system_calls;

use std::io;
use std::os::fd::OwnedFd;
use std::process;
use std::thread;

use kiln_confinement::{Confinement, ThreadKind};
use kiln_units::ByteSize;
use nix::errno::Errno;
use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};
use rustix::process::{Pid, getppid};

use super::{MEMORY, NOT_CONFINED, Task};
pub(crate) use system_calls::ResultMemory;

/// Returns a file that becomes readable when a child process ends.
pub(super) fn end_of(child: Pid) -> io::Result<OwnedFd> {
    match watch(child) {
        Ok((queue, _)) => Ok(queue.into()),
        // The process has ended already. A pipe without a writer is always readable.
        Err(Errno::ESRCH) => Ok(io::pipe()?.0.into()),
        Err(error) => Err(error.into()),
    }
}

/// Returns a queue with an event for the end of a process, and this event.
fn watch(process: Pid) -> Result<(Kqueue, KEvent), Errno> {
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
    Ok((queue, end))
}

/// Returns whether a child process uses more memory than it may.
pub(super) fn exceeds_memory(child: Pid) -> bool {
    // The call fails only for a process that has ended.
    system_calls::memory_of(child).is_ok_and(|size| ByteSize::from_bytes(size) > MEMORY)
}

/// Confines this process permanently, and ends it together with its parent.
pub(super) fn confine(task: Task, parent: Pid) -> io::Result<()> {
    end_with(parent)?;
    let kind = match task {
        Task::Conversion => ThreadKind::ImageConverter,
        Task::Download => ThreadKind::ImageDownloader,
    };
    Ok(Confinement::new(kind)?.apply()?)
}

/// Starts a thread that ends this process when its parent ends.
fn end_with(parent: Pid) -> io::Result<()> {
    let ended = || io::Error::other("the parent process has ended");
    let (queue, end) = watch(parent).map_err(|_| ended())?;
    // Another process could have the number of the parent by now.
    if getppid() != Some(parent) {
        return Err(ended());
    }
    thread::Builder::new().spawn(move || {
        while queue.kevent(&[], &mut [end], None) == Err(Errno::EINTR) {}
        process::exit(NOT_CONFINED.into());
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::hint::black_box;
    use std::net::TcpListener;
    use std::process::Command;

    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    use super::super::tests::{run, run_task};
    use super::*;
    use crate::error::StoreError;

    /// An image could exploit a bug in the decompression.
    #[test]
    fn a_forbidden_action_fails() {
        let work = || {
            for result in [
                File::open("/etc/passwd").map(drop),
                TcpListener::bind("127.0.0.1:0").map(drop),
                Command::new("/usr/bin/true").status().map(drop),
            ] {
                let error = result.unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            }
            Ok(())
        };
        run_task(Task::Conversion, work).unwrap();
        run_task(Task::Download, work).unwrap();
    }

    #[test]
    fn the_memory_has_a_limit() {
        let work = || {
            let mut memory = Vec::new();
            loop {
                memory.push(black_box(vec![1_u8; 1 << 24]));
            }
        };
        let error = run(work).unwrap_err();
        assert!(matches!(error, StoreError::TooMuchMemory), "{error:?}");
    }

    #[test]
    fn a_result_arrives_up_to_its_maximum_size() {
        for (size, max_size) in [(0, 10), (10, 10), (100_000, 200_000)] {
            let mut memory = ResultMemory::new(max_size).unwrap();
            let result = vec![7; size];
            run(|| {
                memory.write(&result).unwrap();
                Ok(())
            })
            .unwrap();
            assert_eq!(memory.read().unwrap(), result);
        }
        let mut memory = ResultMemory::new(10).unwrap();
        let error = memory.write(&[7; 11]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
    }

    #[test]
    fn the_end_of_a_process_is_known_afterwards() {
        let mut child = Command::new("/usr/bin/true").spawn().unwrap();
        let process = Pid::from_child(&child);
        child.wait().unwrap();
        let end = end_of(process).unwrap();
        let mut files = [PollFd::new(&end, PollFlags::IN)];
        assert_eq!(poll(&mut files, Some(&Timespec::default())), Ok(1));
    }
}
