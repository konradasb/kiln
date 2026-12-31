//! The end of the writes to a file.
#![expect(unsafe_code, reason = "no safe function reports the error of `close`")]

use std::fs::File;
use std::io;
use std::os::fd::IntoRawFd;

/// Closes a file. Filesystems on a network, such as NFS, can report only here that the last content
/// was not written. The drop of a [`File`] ignores this error.
pub(crate) fn close(file: File) -> io::Result<()> {
    let descriptor = file.into_raw_fd();
    // SAFETY: `into_raw_fd` has transferred the ownership of the open descriptor to this function,
    // which does not use it again, also not after an error.
    unsafe { rustix::io::try_close(descriptor) }?;
    Ok(())
}
