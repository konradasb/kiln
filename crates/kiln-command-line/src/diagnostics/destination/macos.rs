//! Writes of no more than macOS accepts at once.

use std::io::{self, ErrorKind, Write};
use std::os::fd::{AsFd, AsRawFd};

use nix::libc::timespec;
use nix::sys::event::{EvFlags, EventFilter, FilterFlag, KEvent, Kqueue};

/// The timeout of a call that does not wait.
const NO_WAIT: timespec = timespec {
    tv_sec: 0,
    tv_nsec: 0,
};

/// Writes a part of a message to a file, as far as the file has room. The write can still block if
/// another thread or process fills the file at the same time.
pub(super) fn write_at_once(output: &mut (impl Write + AsFd), piece: &[u8]) -> io::Result<usize> {
    match piece.get(..room(output)).unwrap_or(piece) {
        [] => Err(ErrorKind::WouldBlock.into()),
        piece => output.write(piece),
    }
}

/// Returns the number of bytes that a file accepts without blocking.
///
/// `poll` reports a pipe with 512 free bytes, a terminal with 1024 and a FIFO with 2 as writable,
/// and a longer write would block.
fn room(file: &impl AsFd) -> usize {
    let Ok(file) = usize::try_from(file.as_fd().as_raw_fd()) else {
        return 0;
    };
    let request = KEvent::new(
        file,
        EventFilter::EVFILT_WRITE,
        EvFlags::EV_ADD,
        FilterFlag::empty(),
        0,
        0,
    );
    let mut events = [request];
    let queue = Kqueue::new();
    match queue.and_then(|queue| queue.kevent(&[request], &mut events, Some(NO_WAIT))) {
        Ok(0) => 0,
        // The write returns the error of a file without a reader.
        Ok(_) if events[0].flags().contains(EvFlags::EV_EOF) => usize::MAX,
        Ok(_) => usize::try_from(events[0].data()).unwrap_or(0),
        // The file is a device without this event, such as `/dev/null`, or this process has reached
        // its limit of open files.
        Err(_) => usize::MAX,
    }
}
