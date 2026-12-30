//! Random bytes of Linux.

use std::io;

use rustix::io::Errno;
use rustix::rand::{GetRandomFlags, getrandom};

/// Fills a buffer, and waits until the kernel can provide random numbers.
pub(crate) fn fill(bytes: &mut [u8]) -> io::Result<()> {
    fill_with(bytes, GetRandomFlags::empty())
}

/// Fills a buffer without a wait.
pub(crate) fn fill_now(bytes: &mut [u8]) -> io::Result<()> {
    fill_with(bytes, GetRandomFlags::NONBLOCK)
}

/// Fills a buffer with these flags. The kernel returns up to 256 bytes at once, and a signal can
/// interrupt a longer request.
fn fill_with(mut bytes: &mut [u8], flags: GetRandomFlags) -> io::Result<()> {
    while !bytes.is_empty() {
        match getrandom(&mut *bytes, flags) {
            Ok(count) => bytes = bytes.get_mut(count..).unwrap_or_default(),
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}
