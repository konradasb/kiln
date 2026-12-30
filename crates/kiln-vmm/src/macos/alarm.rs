//! A file that becomes readable at a time: a kernel queue with a timer.
#![expect(unsafe_code, reason = "no safe library sets the clock of such a timer")]

use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::ptr;
use std::time::Duration;

use rustix::event::kqueue::kqueue;
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::time::{ClockId, clock_gettime};

/// The longest time of a timer, about 146 years.
const MAX_NANOSECONDS: i64 = i64::MAX / 2;

/// Returns the time since the boot of the host, including the time during which it was suspended.
pub(crate) fn time_since_boot() -> Duration {
    // On this system, only this clock includes a suspension. The kernel never returns a negative
    // time for it.
    Duration::try_from(clock_gettime(ClockId::Monotonic)).unwrap_or_default()
}

/// Returns a file that is readable from this time after the boot on.
pub(crate) fn alarm_at(time: Duration) -> io::Result<OwnedFd> {
    let queue = kqueue()?;
    fcntl_setfd(&queue, FdFlags::CLOEXEC)?;
    let left = time.saturating_sub(time_since_boot()).as_nanos();
    let left = i64::try_from(left).unwrap_or(i64::MAX).min(MAX_NANOSECONDS);
    let timer = libc::kevent {
        ident: 0,
        filter: libc::EVFILT_TIMER,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        // The clock includes the time during which the host is suspended.
        fflags: libc::NOTE_NSECONDS | libc::NOTE_MACH_CONTINUOUS_TIME,
        // The addresses of the target are 64 bits wide.
        data: isize::try_from(left).unwrap_or(isize::MAX),
        udata: ptr::null_mut(),
    };
    let nothing = ptr::null_mut();
    // SAFETY: the kernel reads one event, which outlives the call, and returns none.
    let result = unsafe {
        libc::kevent(
            queue.as_raw_fd(),
            &raw const timer,
            1,
            nothing,
            0,
            ptr::null(),
        )
    };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(queue)
}
