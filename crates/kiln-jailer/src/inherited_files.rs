//! Open files inherited from the caller, most likely by mistake.
#![expect(
    unsafe_code,
    reason = "neither rustix nor nix has a safe function for close_range"
)]

use std::io;

use crate::JailError;

/// The first file descriptor after standard input, output and error.
const FIRST: libc::c_uint = 3;

/// Marks all file descriptors except the standard ones as close-on-exec. A file from outside would
/// be a way out of the jail.
pub(crate) fn close_on_execution() -> Result<(), JailError> {
    // SAFETY: the call only sets a flag on file descriptors. They stay open while this program
    // runs, so no descriptor that Rust code owns becomes invalid.
    let result = unsafe {
        libc::syscall(
            libc::SYS_close_range,
            FIRST,
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        )
    };
    if result == 0 {
        return Ok(());
    }
    Err(JailError::Privileges {
        action: "close the files of the caller",
        source: io::Error::last_os_error(),
    })
}
