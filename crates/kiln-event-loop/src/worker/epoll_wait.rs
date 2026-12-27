//! `epoll_wait` with a precise timeout.
//!
//! The wrapper of `vmm-sys-util` takes milliseconds, but a disk holds completed requests for only
//! some microseconds. This module therefore calls `epoll_pwait2`, which takes nanoseconds. A wait
//! without a precise timeout uses the older call, which is about 1% faster in a loop that polls.

use std::io;
use std::os::fd::AsRawFd;
use std::ptr;
use std::time::Duration;

use libc::{SYS_epoll_pwait2, c_long, epoll_event, syscall, timespec};
use vmm_sys_util::epoll::{Epoll, EpollEvent};

/// The size of a signal set in the kernel, which ignores it without a set.
const SIGNAL_SET_SIZE: usize = 8;

/// Waits for events, and returns their number. Without a timeout, the wait is unlimited.
pub(super) fn epoll_wait(
    epoll: &Epoll,
    timeout: Option<Duration>,
    events: &mut [EpollEvent],
) -> io::Result<usize> {
    match timeout {
        None => epoll.wait(-1, events),
        Some(Duration::ZERO) => epoll.wait(0, events),
        Some(timeout) => precise_wait(epoll, timeout, events),
    }
}

/// Waits for events for at most this timeout, and returns their number.
fn precise_wait(epoll: &Epoll, timeout: Duration, events: &mut [EpollEvent]) -> io::Result<usize> {
    let timeout = timespec_of(timeout);
    // SAFETY: `EpollEvent` is a transparent wrapper of `epoll_event`. The kernel writes at most
    // `events.len()` of them to the slice, which is borrowed mutably. `timeout` lives until the end
    // of the call, and the kernel accepts null pointers for it and for the signal set.
    let count = unsafe {
        syscall(
            SYS_epoll_pwait2,
            epoll.as_raw_fd(),
            events.as_mut_ptr().cast::<epoll_event>(),
            c_long::try_from(events.len()).unwrap_or(c_long::MAX),
            timeout.as_ref().map_or(ptr::null(), ptr::from_ref),
            ptr::null::<libc::sigset_t>(),
            SIGNAL_SET_SIZE,
        )
    };
    usize::try_from(count).map_err(|_| io::Error::last_os_error())
}

/// Converts a timeout, or returns `None` for one of more than 292 billion years.
fn timespec_of(time: Duration) -> Option<timespec> {
    Some(timespec {
        tv_sec: time.as_secs().try_into().ok()?,
        tv_nsec: time.subsec_nanos().into(),
    })
}
