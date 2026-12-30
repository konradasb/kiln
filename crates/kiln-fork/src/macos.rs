//! Open files and threads of a process on macOS.

use std::io;
use std::mem::{self, MaybeUninit};
use std::os::fd::RawFd;

use libc::{PROC_PIDLISTFDS, c_int, proc_fdinfo, proc_taskinfo};

use crate::process::FIRST_OF_OTHERS;

/// The number of files for which the first request has room.
const USUAL_FILE_COUNT: usize = 32;

/// Closes all files except the standard ones and those in `kept`. This system can only close files
/// one by one.
///
/// # Safety
///
/// This process must not use any of the closed files again.
pub(crate) unsafe fn close_others(kept: &[RawFd]) -> io::Result<()> {
    for file in open_files()? {
        if file >= FIRST_OF_OTHERS && !kept.contains(&file) {
            // SAFETY: the caller guarantees that this process does not use the file.
            unsafe { libc::close(file) };
        }
    }
    Ok(())
}

/// Returns the descriptors of all open files. A process in a sandbox can request this list, but it
/// cannot open `/dev/fd`.
fn open_files() -> io::Result<Vec<RawFd>> {
    let entry_size = mem::size_of::<proc_fdinfo>();
    let mut capacity = USUAL_FILE_COUNT;
    loop {
        let mut entries = Vec::<proc_fdinfo>::with_capacity(capacity);
        let room = capacity.saturating_mul(entry_size);
        let room = c_int::try_from(room).map_err(io::Error::other)?;
        let own = rustix::process::getpid().as_raw_pid();
        // SAFETY: the kernel writes at most `room` bytes, which is the capacity of `entries`.
        let written = unsafe {
            let start = entries.as_mut_ptr().cast();
            libc::proc_pidinfo(own, PROC_PIDLISTFDS, 0, start, room)
        };
        let count = usize::try_from(written).unwrap_or(0) / entry_size;
        if count == 0 {
            return Err(io::Error::last_os_error());
        }
        // A full list can be incomplete.
        if count < capacity {
            // SAFETY: the kernel has initialised this number of entries.
            unsafe { entries.set_len(count) };
            return Ok(entries.iter().map(|entry| entry.proc_fd).collect());
        }
        capacity = capacity.saturating_mul(2);
    }
}

/// Returns whether this process has other threads than the calling one.
pub(crate) fn has_other_threads() -> io::Result<bool> {
    let mut task = MaybeUninit::<proc_taskinfo>::zeroed();
    let size = c_int::try_from(mem::size_of::<proc_taskinfo>()).map_err(io::Error::other)?;
    let own = rustix::process::getpid().as_raw_pid();
    // SAFETY: the kernel writes at most `size` bytes to the structure, which has this size.
    let result = unsafe {
        libc::proc_pidinfo(
            own,
            libc::PROC_PIDTASKINFO,
            0,
            task.as_mut_ptr().cast(),
            size,
        )
    };
    if result != size {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel has filled the whole structure, which consists of integers.
    let task = unsafe { task.assume_init() };
    Ok(task.pti_threadnum != 1)
}
