//! The correction of the wall clock after a long gap in the execution of an aarch64 guest.
//!
//! After a pause or a restore, the counter of an aarch64 guest advances by at most 10 s, because
//! Linux does not tolerate a longer jump. The wall clock is then behind. The real-time clock (RTC)
//! always has the time of the host. See decision 0116.
//!
//! The agent needs no notification from the host. It compares the clocks after each sleep of 5 s. A
//! jump of 10 s ends the sleep immediately, and the sleep then took at least 5 s too long. A guest
//! that is restored with the clock option `continue` has no jump, so its clock is not corrected.
//!
//! After the sleep of a Mac, the guest can run for some milliseconds before the counter jumps
//! (decision 0311). A comparison in this time finds a difference without a jump, so a single
//! difference does not count as a time that the guest has set itself.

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

/// The time after an agreement of the clocks during which a difference does not count. It includes
/// one comparison, but not two.
const DOUBT: Duration = Duration::from_millis(7500);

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
    /// The uptime at which the wall clock last agreed with the RTC. If that was too long ago, the
    /// guest has a time of its own, which the agent must not change.
    agreed_at: Option<Duration>,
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
    let mut last = sample(None)?;
    loop {
        thread::sleep(PERIOD);
        let mut now = sample(last.agreed_at)?;
        if needs_correction(&last, &now) {
            set_to_rtc()?;
            now = sample(last.agreed_at)?;
        }
        last = now;
    }
}

/// Returns whether the uptime has jumped since the last sample, in a guest with the time of the
/// host.
fn needs_correction(last: &Sample, now: &Sample) -> bool {
    let passed = now.uptime.saturating_sub(last.uptime);
    let had_host_time = last
        .agreed_at
        .is_some_and(|time| last.uptime.saturating_sub(time) < DOUBT);
    had_host_time && passed >= PERIOD + JUMP
}

/// Compares the clocks, which last agreed at the uptime `agreed_at`.
fn sample(agreed_at: Option<Duration>) -> io::Result<Sample> {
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
                agreed_at: if is_host_time {
                    Some(uptime)
                } else {
                    agreed_at
                },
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

    /// Returns a sample at this uptime, with the uptime of the last agreement.
    fn at(seconds: u64, agreed_at: Option<u64>) -> Sample {
        Sample {
            uptime: Duration::from_secs(seconds),
            agreed_at: agreed_at.map(Duration::from_secs),
        }
    }

    #[test]
    fn a_jump_needs_a_correction() {
        // The jump occurs at the beginning and at the end of the sleep.
        for uptime in [110, 115] {
            assert!(needs_correction(
                &at(100, Some(100)),
                &at(uptime, Some(100))
            ));
        }
    }

    #[test]
    fn a_comparison_between_the_wake_of_the_host_and_the_jump_is_harmless() {
        assert!(needs_correction(&at(105, Some(100)), &at(115, Some(100))));
    }

    #[test]
    fn a_guest_with_its_own_time_keeps_it() {
        assert!(!needs_correction(&at(100, None), &at(115, None)));
        assert!(!needs_correction(&at(110, Some(100)), &at(125, Some(100))));
    }

    #[test]
    fn a_change_of_the_wall_clock_without_a_jump_is_kept() {
        // This is also a restore with the clock option `continue`.
        assert!(!needs_correction(&at(100, Some(100)), &at(105, Some(100))));
    }
}
