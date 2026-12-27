//! The correction of the wall clock after a long gap in the execution of an aarch64 guest.
//!
//! After a pause or a restore, the counter of an aarch64 guest advances by at most 10 s, because
//! Linux does not tolerate a longer jump. The wall clock is then behind. The real-time clock (RTC)
//! always has the time of the host. See decision 0116.
//!
//! The agent needs no notification from the host. It compares the clocks after each sleep of 5 s. A
//! jump of 10 s ends the sleep immediately, and the sleep then took at least 5 s too long. A guest
//! that is restored with the clock option `continue` has no jump, so its clock is not corrected.

use std::fs;
use std::io;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustix::time::{ClockId, Timespec, clock_gettime, clock_settime};

/// The file with the time of the RTC, in seconds since the Unix epoch.
const RTC: &str = "/sys/class/rtc/rtc0/since_epoch";

/// The time between two comparisons, which is at most half of the longest jump.
const PERIOD: Duration = Duration::from_secs(5);

/// The delay of a sleep that indicates a jump. A jump of 10 s causes a delay of at least 5 s.
const JUMP: Duration = Duration::from_secs(4);

/// The largest difference between two clocks that agree. The RTC has a resolution of one second.
const TOLERANCE: Duration = Duration::from_secs(2);

/// The time between two reads of the RTC during the wait for its next second. This is also the
/// precision of a corrected clock.
const RTC_POLL: Duration = Duration::from_millis(5);

/// The clocks of the guest at the same moment.
#[derive(Clone, Copy, Debug)]
struct Sample {
    /// The time since the boot of the guest.
    uptime: Duration,
    /// Whether the wall clock agrees with the RTC. If it does not, the guest has a time of its own,
    /// which the agent must not change.
    is_host_time: bool,
}

/// Starts a thread that corrects the wall clock. The thread ends if the guest has no RTC.
pub(crate) fn start_correction() {
    let started = thread::Builder::new().name("clock".to_owned()).spawn(|| {
        if let Err(error) = correct_after_jumps()
            && error.kind() != io::ErrorKind::NotFound
        {
            eprintln!("kiln-agent: cannot correct the wall clock: {error}");
        }
    });
    if let Err(error) = started {
        eprintln!("kiln-agent: cannot start a thread for the wall clock: {error}");
    }
}

/// Corrects the wall clock after each jump. Returns only after an error.
fn correct_after_jumps() -> io::Result<()> {
    let mut last = sample()?;
    loop {
        thread::sleep(PERIOD);
        let mut now = sample()?;
        if needs_correction(&last, &now) {
            set_to_rtc()?;
            now = sample()?;
        }
        last = now;
    }
}

/// Returns whether the uptime has jumped since the last sample, in a guest with the time of the
/// host.
fn needs_correction(last: &Sample, now: &Sample) -> bool {
    let passed = now.uptime.saturating_sub(last.uptime);
    last.is_host_time && passed >= PERIOD + JUMP
}

/// Compares the clocks.
fn sample() -> io::Result<Sample> {
    loop {
        // If the guest stops between the reads, the next comparison detects the jump, and needs the
        // result of the previous one.
        let uptime = uptime();
        let is_host_time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .abs_diff(rtc()?)
            < TOLERANCE;
        if self::uptime().saturating_sub(uptime) < JUMP {
            return Ok(Sample {
                uptime,
                is_host_time,
            });
        }
    }
}

/// Sets the wall clock to the time of the RTC, if they differ.
fn set_to_rtc() -> io::Result<()> {
    let first = rtc()?;
    // The first correction is immediate, but up to one second too low.
    advance_to(first)?;
    loop {
        thread::sleep(RTC_POLL);
        let next = rtc()?;
        if next != first {
            return advance_to(next);
        }
    }
}

/// Advances the wall clock to this time. A clock that is later or almost correct is not changed,
/// for example one that a time server has already corrected.
fn advance_to(time: Duration) -> io::Result<()> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    if time.saturating_sub(now) <= RTC_POLL * 2 {
        return Ok(());
    }
    let time = Timespec::try_from(time).map_err(io::Error::other)?;
    Ok(clock_settime(ClockId::Realtime, time)?)
}

/// Returns the time since the boot of the guest.
fn uptime() -> Duration {
    // The uptime is never negative.
    Duration::try_from(clock_gettime(ClockId::Boottime)).unwrap_or_default()
}

/// Returns the time of the RTC since the Unix epoch.
fn rtc() -> io::Result<Duration> {
    let seconds = fs::read_to_string(RTC)?;
    let seconds = seconds.trim().parse().map_err(io::Error::other)?;
    Ok(Duration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a sample at this uptime.
    fn at(seconds: u64, is_host_time: bool) -> Sample {
        Sample {
            uptime: Duration::from_secs(seconds),
            is_host_time,
        }
    }

    #[test]
    fn a_jump_needs_a_correction() {
        // The jump occurs at the beginning and at the end of the sleep.
        for uptime in [110, 115] {
            assert!(needs_correction(&at(100, true), &at(uptime, false)));
        }
    }

    #[test]
    fn a_guest_with_its_own_time_keeps_it() {
        assert!(!needs_correction(&at(100, false), &at(115, false)));
    }

    #[test]
    fn a_change_of_the_wall_clock_without_a_jump_is_kept() {
        // This is also a restore with the clock option `continue`.
        assert!(!needs_correction(&at(100, true), &at(105, false)));
    }
}
