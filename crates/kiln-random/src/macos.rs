//! Random bytes of macOS, whose generator is ready before the first program runs.
#![expect(unsafe_code, reason = "`rustix` does not provide `getentropy`")]

use std::io;

/// The maximum size of a request.
const MAX_REQUEST: usize = 256;

/// Fills a buffer.
pub(crate) fn fill(bytes: &mut [u8]) -> io::Result<()> {
    for part in bytes.chunks_mut(MAX_REQUEST) {
        // SAFETY: the kernel writes `part.len()` bytes to the slice, which is borrowed mutably.
        if unsafe { libc::getentropy(part.as_mut_ptr().cast(), part.len()) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Fills a buffer. The kernel never waits for entropy.
pub(crate) fn fill_now(bytes: &mut [u8]) -> io::Result<()> {
    fill(bytes)
}
