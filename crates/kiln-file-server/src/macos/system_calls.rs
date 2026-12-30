//! System calls without a safe interface in a library.

use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::ptr;

use libc::{c_int, off_t};
use rustix::io::Errno;
use rustix::process::Pid;

/// The flag of [`fsync_volume_np`] that also empties the volatile cache of the drive.
const SYNC_VOLUME_FULLSYNC: c_int = 1;

/// The flag of [`fsync_volume_np`] that waits for the end of the transfers.
const SYNC_VOLUME_WAIT: c_int = 2;

unsafe extern "C" {
    /// Writes all changes in the file system of an open file to its drive. Returns 0 or an error
    /// number.
    fn fsync_volume_np(file: c_int, flags: c_int) -> c_int;
}

/// Returns the error of a call that returns -1 after a failure.
fn check(result: c_int) -> Result<c_int, Errno> {
    if result == -1 {
        let error = std::io::Error::last_os_error();
        return Err(Errno::from_io_error(&error).unwrap_or(Errno::IO));
    }
    Ok(result)
}

/// Makes all changes in the file system of an open file durable.
pub(super) fn synchronize_volume(file: &OwnedFd) -> Result<(), Errno> {
    // SAFETY: the call has no pointers, and the descriptor is open.
    let result =
        unsafe { fsync_volume_np(file.as_raw_fd(), SYNC_VOLUME_FULLSYNC | SYNC_VOLUME_WAIT) };
    match result {
        0 => Ok(()),
        -1 => check(result).map(drop),
        error => Err(Errno::from_raw_os_error(error)),
    }
}

/// Reads the target of an open symbolic link. Returns its length.
pub(super) fn read_link(link: &OwnedFd, buffer: &mut [u8]) -> Result<usize, Errno> {
    // SAFETY: the kernel writes at most as many bytes as the buffer has.
    let result =
        unsafe { libc::freadlink(link.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
    usize::try_from(check(result)?).map_err(|_| Errno::IO)
}

/// Reserves this many bytes on the drive after the end of a file, whose size stays the same.
pub(super) fn reserve_after_end(file: &OwnedFd, size: off_t) -> Result<(), Errno> {
    let mut request = libc::fstore_t {
        fst_flags: libc::F_ALLOCATEALL,
        fst_posmode: libc::F_PEOFPOSMODE,
        fst_offset: 0,
        fst_length: size,
        fst_bytesalloc: 0,
    };
    // SAFETY: the kernel reads and writes the structure, which this command expects.
    let result = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PREALLOCATE, &raw mut request) };
    check(result).map(drop)
}

/// Releases a range of a file, which then reads as zeros. The range must consist of whole blocks of
/// the file system.
pub(super) fn punch_hole(file: &OwnedFd, offset: off_t, size: off_t) -> Result<(), Errno> {
    let request = libc::fpunchhole_t {
        fp_flags: 0,
        reserved: 0,
        fp_offset: offset,
        fp_length: size,
    };
    // SAFETY: the kernel reads the structure, which this command expects.
    let result = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PUNCHHOLE, &raw const request) };
    check(result).map(drop)
}

/// Returns a queue that becomes readable when a process exits.
pub(super) fn watch_process(process: Pid) -> Result<OwnedFd, Errno> {
    let queue = rustix::event::kqueue::kqueue()?;
    let raw: RawFd = queue.as_raw_fd();
    let process = usize::try_from(process.as_raw_pid()).map_err(|_| Errno::SRCH)?;
    let change = libc::kevent {
        ident: process,
        filter: libc::EVFILT_PROC,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        fflags: libc::NOTE_EXIT,
        data: 0,
        udata: ptr::null_mut(),
    };
    // SAFETY: the kernel reads one change, and writes no events.
    let result =
        unsafe { libc::kevent(raw, &raw const change, 1, ptr::null_mut(), 0, ptr::null()) };
    check(result)?;
    Ok(queue)
}
