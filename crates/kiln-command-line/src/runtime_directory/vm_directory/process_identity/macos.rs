//! Queries about processes with the C library.

use std::ffi::CStr;
use std::io::{self, ErrorKind};
use std::mem::{MaybeUninit, size_of};
use std::path::Path;
use std::ptr;

use libc::{PROC_PIDTBSDINFO, SZOMB, c_int, proc_bsdinfo};
use rustix::process::Pid;

/// The number of microseconds in a second.
const MICROSECONDS: u64 = 1_000_000;

/// The size of a UUID as text, including the terminating zero.
const UUID_SIZE: usize = 37;

/// Returns the ID of the current boot.
pub(super) fn boot_id() -> io::Result<String> {
    let mut text = [0_u8; UUID_SIZE];
    let mut size = text.len();
    let name = c"kern.bootsessionuuid";
    // SAFETY: the kernel writes at most `size` bytes to `text`, and changes no setting.
    let result = unsafe {
        let text = text.as_mut_ptr().cast();
        libc::sysctlbyname(name.as_ptr(), text, &raw mut size, ptr::null_mut(), 0)
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    let text = CStr::from_bytes_until_nul(&text).map_err(io::Error::other)?;
    Ok(text.to_string_lossy().into_owned())
}

/// Returns the start time of a running process, in microseconds since 1970.
pub(super) fn start_time(id: u32) -> io::Result<u64> {
    let id = c_int::try_from(id).map_err(io::Error::other)?;
    let size = c_int::try_from(size_of::<proc_bsdinfo>()).map_err(io::Error::other)?;
    let mut information = MaybeUninit::<proc_bsdinfo>::uninit();
    // SAFETY: the kernel writes at most `size` bytes to `information`.
    let written = unsafe {
        let information = information.as_mut_ptr().cast();
        libc::proc_pidinfo(id, PROC_PIDTBSDINFO, 0, information, size)
    };
    if written != size {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel has written the whole structure.
    let information = unsafe { information.assume_init() };
    // The parent has not read the exit code yet.
    if information.pbi_status == SZOMB {
        return Err(ErrorKind::NotFound.into());
    }
    let seconds = information.pbi_start_tvsec.saturating_mul(MICROSECONDS);
    Ok(seconds.saturating_add(information.pbi_start_tvusec))
}

/// Returns true. A process that serves the socket of a VM directory always has the lock as its
/// input on this system. Only the child of a forked VM, which requires Linux, can serve the socket
/// of another process.
pub(crate) fn has_as_input(_process: Pid, _file: &Path) -> bool {
    true
}
