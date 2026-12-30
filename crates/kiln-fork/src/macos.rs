//! Open files and threads of a process on macOS.

use std::fs::{self, DirEntry};
use std::io;
use std::mem::{self, MaybeUninit};
use std::os::fd::RawFd;

use libc::{c_int, proc_taskinfo};

use crate::process::FIRST_OF_OTHERS;

/// The directory with an entry for each open file of the calling process.
const OPEN_FILES: &str = "/dev/fd";

/// Closes all files except the standard ones and those in `kept`. This system can only close files
/// one by one.
///
/// # Safety
///
/// This process must not use any of the closed files again.
pub(crate) unsafe fn close_others(kept: &[RawFd]) -> io::Result<()> {
    let numbers = fs::read_dir(OPEN_FILES)?.map(|entry| Ok(number_of(&entry?)));
    // This closes the directory. Its own file is also in the list, but has no owner any more.
    let numbers: Vec<_> = numbers.collect::<io::Result<_>>()?;
    let numbers = numbers.into_iter().flatten();
    for file in numbers.filter(|file| *file >= FIRST_OF_OTHERS && !kept.contains(file)) {
        // SAFETY: the caller guarantees that this process does not use the file.
        unsafe { libc::close(file) };
    }
    Ok(())
}

/// Returns the file descriptor of an entry in [`OPEN_FILES`].
fn number_of(entry: &DirEntry) -> Option<RawFd> {
    entry.file_name().to_str()?.parse().ok()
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
