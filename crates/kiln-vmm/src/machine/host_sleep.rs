//! The sleep of the host, as far as the clocks of the guest lack it.
//!
//! The counter of a guest on a Mac stands still while the Mac sleeps. The guest has then missed
//! some time, as after a pause, and the next resume ends both in the same way. See decision 0311.

use std::os::fd::{AsFd, BorrowedFd};
use std::time::Duration;

use crate::system::{WakeAlarm, time_asleep};

/// The shortest sleep that a guest learns of. A shorter one counts together with the next.
const SHORTEST: Duration = Duration::from_secs(1);

/// The time during which a guest has not run.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct PauseLength {
    /// The part during which the counter of the host advanced.
    pub(super) counted: Duration,
    /// The part during which the host slept, and its counter stood still.
    pub(super) asleep: Duration,
}

impl PauseLength {
    /// Returns the whole time.
    pub(super) fn total(self) -> Duration {
        self.counted.saturating_add(self.asleep)
    }
}

/// The sleep of the host since the clocks of the guest were correct.
#[derive(Debug)]
pub(super) struct HostSleep {
    /// The part of [`time_asleep`] that the guest has not missed, or already knows of.
    known: Duration,
    /// The alarm for the end of a sleep, once the guest has run.
    alarm: Option<WakeAlarm>,
    /// A sleep of the host for a test.
    #[cfg(test)]
    simulated: Duration,
}

impl HostSleep {
    /// Returns the state of a guest whose clocks are correct.
    pub(super) fn new() -> Self {
        Self {
            known: time_asleep(),
            alarm: None,
            #[cfg(test)]
            simulated: Duration::ZERO,
        }
    }

    /// Returns the total time during which the host has slept.
    #[cfg_attr(
        not(test),
        expect(clippy::unused_self, reason = "a test adds a time of its own")
    )]
    fn time_asleep(&self) -> Duration {
        let time = time_asleep();
        #[cfg(test)]
        let time = time.saturating_add(self.simulated);
        time
    }

    /// Returns the time that the guest has missed, or zero if it is short.
    pub(super) fn missed(&self) -> Duration {
        let missed = self.time_asleep().saturating_sub(self.known);
        if missed < SHORTEST {
            return Duration::ZERO;
        }
        missed
    }

    /// Notes that the clocks of the guest include this much of the time that it has missed.
    pub(super) fn note_known(&mut self, time: Duration) {
        self.known = self.known.saturating_add(time);
    }

    /// Notes that the clocks of the guest are correct.
    pub(super) fn note_correct_clocks(&mut self) {
        self.known = self.time_asleep();
    }

    /// Sets the alarm, if it is not set yet. Without it, the guest learns of a sleep only at the
    /// next request for the VM.
    pub(super) fn set_alarm(&mut self) {
        if self.alarm.is_some() {
            return;
        }
        match WakeAlarm::new() {
            Ok(alarm) => self.alarm = alarm,
            Err(error) => log::warn!("the VM cannot detect a sleep of the host: {error}"),
        }
    }

    /// Returns the file that is readable after a sleep, if there is one.
    pub(super) fn alarm(&self) -> Option<BorrowedFd<'_>> {
        self.alarm.as_ref().map(AsFd::as_fd)
    }

    /// Resets the alarm. The caller then calls [`Self::missed`].
    pub(super) fn reset_alarm(&mut self) {
        let taken = self.alarm.as_ref().map(WakeAlarm::take);
        if let Some(Err(error)) = taken {
            log::warn!("the VM can no longer detect a sleep of the host: {error}");
            // The file could remain readable, and would then keep the control thread busy.
            self.alarm = None;
        }
    }

    /// Lets a test continue as if the host had slept.
    #[cfg(test)]
    pub(super) fn simulate(&mut self, time: Duration) {
        self.simulated = self.simulated.saturating_add(time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_guest_learns_of_each_sleep_once() {
        let mut sleep = HostSleep::new();
        assert_eq!(sleep.missed(), Duration::ZERO);
        // Short sleeps add up.
        sleep.simulate(Duration::from_millis(600));
        assert_eq!(sleep.missed(), Duration::ZERO);
        sleep.note_known(sleep.missed());
        sleep.simulate(Duration::from_millis(600));
        let missed = sleep.missed();
        assert!(missed.abs_diff(Duration::from_millis(1200)) < Duration::from_millis(100));
        sleep.note_known(missed);
        assert_eq!(sleep.missed(), Duration::ZERO);
        sleep.simulate(Duration::from_hours(8));
        assert!(sleep.missed() > Duration::from_hours(7));
        sleep.note_correct_clocks();
        assert_eq!(sleep.missed(), Duration::ZERO);
    }
}
