//! Transfers between a file and guest memory. The kernel copies the data, so no reference to guest
//! memory exists.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::ptr::NonNull;

/// Reads exactly `length` bytes from `position` of a file.
///
/// # Safety
///
/// `length` bytes must be writable at `destination`, and must not be part of a Rust object.
pub(super) unsafe fn read_file(
    file: &File,
    position: u64,
    destination: NonNull<u8>,
    length: usize,
) -> io::Result<()> {
    transfer(
        position,
        length,
        ErrorKind::UnexpectedEof,
        |done, position| {
            // SAFETY: `done` is less than `length`, so the remaining bytes are writable, and the
            // call requests no more than these.
            unsafe {
                let rest = destination.add(done).as_ptr().cast();
                libc::pread(file.as_raw_fd(), rest, length.abs_diff(done), position)
            }
        },
    )
}

/// Writes exactly `length` bytes to `position` of a file.
///
/// # Safety
///
/// `length` bytes must be readable at `source`, and must not be part of a Rust object.
pub(super) unsafe fn write_file(
    file: &File,
    position: u64,
    source: NonNull<u8>,
    length: usize,
) -> io::Result<()> {
    transfer(position, length, ErrorKind::WriteZero, |done, position| {
        // SAFETY: `done` is less than `length`, so the remaining bytes are readable, and the call
        // writes no more than these.
        unsafe {
            let rest = source.add(done).as_ptr().cast();
            libc::pwrite(file.as_raw_fd(), rest, length.abs_diff(done), position)
        }
    })
}

/// Calls `step` until all bytes are transferred. It receives the number of transferred bytes and
/// the next file position, and returns the result of the system call. If a call transfers nothing,
/// the error is `at_end`.
fn transfer(
    position: u64,
    length: usize,
    at_end: ErrorKind,
    step: impl Fn(usize, libc::off_t) -> isize,
) -> io::Result<()> {
    let mut done = 0;
    while done < length {
        let position = u64::try_from(done)
            .ok()
            .and_then(|done| position.checked_add(done))
            .and_then(|position| libc::off_t::try_from(position).ok())
            .ok_or(ErrorKind::InvalidInput)?;
        match usize::try_from(step(done, position)) {
            Ok(0) => return Err(at_end.into()),
            Ok(moved) => done = done.saturating_add(moved),
            Err(_) => {
                let error = io::Error::last_os_error();
                if error.kind() != ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }
    }
    Ok(())
}
