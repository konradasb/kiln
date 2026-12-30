//! Requests to the drivers of Linux (`ioctl`).
//!
//! The crates for tap devices, vhost-net and VFIO define their requests, and issue them with these
//! functions. The drivers exist only on Linux. On other systems, every request fails, so these
//! crates need no second implementation there.

#[cfg_attr(not(target_os = "linux"), path = "issue/absent.rs")]
mod issue;

use std::io;
use std::os::fd::AsRawFd;
use std::ptr;

use libc::{c_int, c_ulong, c_void};

/// Issues a request without an argument. Returns the result of the driver, which is not negative.
///
/// # Errors
///
/// Fails if the driver refuses the request.
///
/// # Safety
///
/// The request must not have an argument.
pub unsafe fn ioctl(file: &impl AsRawFd, request: c_ulong) -> io::Result<c_int> {
    // SAFETY: the driver ignores the argument.
    unsafe { issue::issue(file.as_raw_fd(), request, ptr::null_mut()) }
}

/// Issues a request whose argument is a number.
///
/// # Errors
///
/// Fails if the driver refuses the request.
///
/// # Safety
///
/// The driver must treat the argument as a number, not as an address.
pub unsafe fn ioctl_with_val(
    file: &impl AsRawFd,
    request: c_ulong,
    value: c_ulong,
) -> io::Result<c_int> {
    // Registers have 64 bits, so the conversion is exact.
    let argument = ptr::without_provenance_mut(usize::try_from(value).unwrap_or(usize::MAX));
    // SAFETY: the caller guarantees that the driver does not access memory at this address.
    unsafe { issue::issue(file.as_raw_fd(), request, argument) }
}

/// Issues a request whose argument the driver only reads.
///
/// # Errors
///
/// Fails if the driver refuses the request.
///
/// # Safety
///
/// `T` must have the layout of the argument of this request, and all addresses in it must be valid
/// for the request.
pub unsafe fn ioctl_with_ref<T>(
    file: &impl AsRawFd,
    request: c_ulong,
    argument: &T,
) -> io::Result<c_int> {
    let argument = ptr::from_ref(argument).cast_mut().cast();
    // SAFETY: the reference is valid, and the caller guarantees the rest.
    unsafe { issue::issue(file.as_raw_fd(), request, argument) }
}

/// Issues a request whose argument the driver reads and writes.
///
/// # Errors
///
/// Fails if the driver refuses the request.
///
/// # Safety
///
/// `T` must have the layout of the argument of this request, and all addresses in it must be valid
/// for the request. The driver must write only valid values of `T`.
pub unsafe fn ioctl_with_mut_ref<T>(
    file: &impl AsRawFd,
    request: c_ulong,
    argument: &mut T,
) -> io::Result<c_int> {
    let argument = ptr::from_mut(argument).cast();
    // SAFETY: the reference is valid, and the caller guarantees the rest.
    unsafe { issue::issue(file.as_raw_fd(), request, argument) }
}

/// Issues a request whose argument has a variable size.
///
/// # Errors
///
/// Fails if the driver refuses the request.
///
/// # Safety
///
/// The argument must be valid for all bytes that the driver reads for this request.
pub unsafe fn ioctl_with_ptr<T>(
    file: &impl AsRawFd,
    request: c_ulong,
    argument: *const T,
) -> io::Result<c_int> {
    let argument: *const c_void = argument.cast();
    // SAFETY: the caller guarantees the conditions.
    unsafe { issue::issue(file.as_raw_fd(), request, argument.cast_mut()) }
}

/// Issues a request whose argument has a variable size, and which the driver changes.
///
/// # Errors
///
/// Fails if the driver refuses the request.
///
/// # Safety
///
/// The argument must be valid for all bytes that the driver reads or writes for this request.
pub unsafe fn ioctl_with_mut_ptr<T>(
    file: &impl AsRawFd,
    request: c_ulong,
    argument: *mut T,
) -> io::Result<c_int> {
    // SAFETY: the caller guarantees the conditions.
    unsafe { issue::issue(file.as_raw_fd(), request, argument.cast()) }
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    use super::*;

    #[test]
    fn a_file_without_a_driver_refuses_the_request() {
        let file = File::open("/dev/null").unwrap();
        // SAFETY: `TIOCGWINSZ` of Linux writes four numbers of 16 bits.
        let error = unsafe { ioctl_with_mut_ref(&file, 0x5413, &mut [0_u16; 4]) }.unwrap_err();
        if cfg!(target_os = "linux") {
            assert_eq!(error.raw_os_error(), Some(libc::ENOTTY));
        } else {
            assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        }
    }
}
