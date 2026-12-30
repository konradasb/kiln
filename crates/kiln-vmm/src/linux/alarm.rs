//! A file that becomes readable at a time.

use std::io;
use std::os::fd::OwnedFd;
use std::time::Duration;

use rustix::time::{
    ClockId, Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, clock_gettime,
    timerfd_create, timerfd_settime,
};

/// Returns the time since the boot of the host, including the time during which it was suspended.
pub(crate) fn time_since_boot() -> Duration {
    // The kernel never returns a negative time for this clock.
    Duration::try_from(clock_gettime(ClockId::Boottime)).unwrap_or_default()
}

/// Returns a file that is readable from this time after the boot on.
pub(crate) fn alarm_at(time: Duration) -> io::Result<OwnedFd> {
    let flags = TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK;
    let alarm = timerfd_create(TimerfdClockId::Boottime, flags)?;
    let once = Itimerspec {
        it_interval: Timespec::default(),
        // A longer time than the kernel supports never passes.
        it_value: Timespec::try_from(time).unwrap_or(Timespec {
            tv_sec: i64::MAX,
            tv_nsec: 0,
        }),
    };
    // A relative time of zero would disarm the timer.
    timerfd_settime(&alarm, TimerfdTimerFlags::ABSTIME, &once)?;
    Ok(alarm)
}
