//! A file that becomes readable at a time: a kernel queue with a timer.
#![expect(unsafe_code, reason = "no safe library sets the clock of such a timer")]

use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::ptr;
use std::time::Duration;

use rustix::event::kqueue::kqueue;
use rustix::io::{FdFlags, fcntl_setfd};

/// The longest time of a timer, about 146 years.
const MAX_NANOSECONDS: i64 = i64::MAX / 2;

unsafe extern "C" {
    /// Returns the time of a clock in nanoseconds.
    safe fn clock_gettime_nsec_np(clock: libc::clockid_t) -> u64;
}

/// Returns the time since the boot of the host, including the time during which it was suspended.
///
/// The clock is that of the timer. `CLOCK_MONOTONIC` also includes a suspension, but follows the
/// adjustments of the wall clock. The timer could then expire before the deadline, and the control
/// thread would not sleep until the deadline.
pub(crate) fn time_since_boot() -> Duration {
    Duration::from_nanos(clock_gettime_nsec_np(libc::CLOCK_MONOTONIC_RAW))
}

/// Returns the time since the boot of the host during which it was not suspended. The counter of a
/// guest is based on the same clock.
pub(super) fn time_awake() -> Duration {
    Duration::from_nanos(clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW))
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

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        /// Returns the clock of the timer in units of the processor counter.
        safe fn mach_continuous_time() -> u64;
    }

    #[test]
    fn the_time_is_that_of_the_timer() {
        let ticks = u128::from(mach_continuous_time());
        let frequency = u128::from(kiln_hypervisor::counter_frequency());
        let nanoseconds = ticks * 1_000_000_000 / frequency;
        let timer = Duration::from_nanos(nanoseconds.try_into().unwrap());
        assert!(time_since_boot().abs_diff(timer) < Duration::from_secs(1));
    }
}
