//! Writes that Linux ends instead of waiting.

use std::io::{self, IoSlice, Write};
use std::os::fd::AsFd;

use rustix::io::{Errno, ReadWriteFlags, pwritev2};

/// Writes a part of a message to a file that has room, without blocking if the kernel supports it.
/// Linux before 6.4 does not for a pipe. The write can then block if another thread or process
/// fills the pipe at the same time.
pub(super) fn write_at_once(output: &mut (impl Write + AsFd), piece: &[u8]) -> io::Result<usize> {
    // This is the position for files that have none.
    let position = u64::MAX;
    let pieces = [IoSlice::new(piece)];
    match pwritev2(&*output, &pieces, position, ReadWriteFlags::NOWAIT) {
        Err(Errno::OPNOTSUPP | Errno::INVAL | Errno::NOSYS) => output.write(piece),
        result => Ok(result?),
    }
}
