//! The deadline of a VM, which a client must extend.
//!
//! The deadline holds without any client and any other process, because this process enforces it. A
//! VM whose deadline has passed cannot run: every way to run the guest compares the deadline with
//! the clock ([`Vm::has_passed_deadline`]).
//!
//! Two timers wake up this process:
//!
//! - **The alarm** is a file that the control thread waits for. Its clock includes the time during
//!   which the host is suspended.
//! - **The kill timer** is for a control thread that does not react, for example because it waits
//!   for storage. The kernel then kills the process. Its clock excludes the time during which the
//!   host is suspended. Otherwise, both timers would expire at once when the host wakes up.
//!
//! See decision 0227.

mod kill_timer;

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::time::Duration;

use kiln_spec::{DeadlineAction, DeadlineSpec};
use rustix::time::{
    ClockId, Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, clock_gettime,
    timerfd_create, timerfd_settime,
};

use super::{Action, StopReason, Vm, VmState};
use crate::MachineError;
use crate::vcpus::PAUSE_TIMEOUT;
use kill_timer::KillTimer;

/// The time that the control thread has to halt the guest after the deadline. The pause of a vCPU
/// that does not react fails after [`PAUSE_TIMEOUT`] and
/// [`RELEASE_TIMEOUT`](crate::vcpus::RELEASE_TIMEOUT).
const GRACE_PERIOD: Duration = Duration::from_secs(10);

/// The fix for the errors about a deadline that has passed.
pub(super) const FIX: &str = "extend or remove `lifecycle.deadline` with `kiln update`";

/// The deadline of a VM, with its timers.
#[derive(Debug)]
pub(super) struct Deadline {
    /// The time of the deadline on the clock [`now`].
    time: Duration,
    /// The action at the deadline.
    action: DeadlineAction,
    /// Whether the action has been performed.
    is_met: bool,
    /// The file that is readable from the deadline on.
    alarm: OwnedFd,
    /// The timer that kills this process, until the guest is halted.
    kill_timer: Option<KillTimer>,
}

impl Deadline {
    /// Sets the timers for a deadline after this time.
    pub(super) fn new(time_left: Duration, action: DeadlineAction) -> Result<Self, MachineError> {
        let time = now().saturating_add(time_left);
        let refused = MachineError::exhausted("to create a timer for the deadline");
        let kill_timer = || KillTimer::start(time_left.saturating_add(GRACE_PERIOD));
        let timers = alarm_at(time).and_then(|alarm| Ok((alarm, kill_timer()?)));
        let (alarm, kill_timer) = timers.map_err(refused)?;
        Ok(Self {
            time,
            action,
            is_met: false,
            alarm,
            kill_timer: Some(kill_timer),
        })
    }

    /// Returns the remaining time, or zero if the deadline has passed.
    fn time_left(&self) -> Duration {
        self.time.saturating_sub(now())
    }
}

impl Vm {
    /// Returns a file that becomes readable when the deadline passes. The caller must then call
    /// [`Self::take_events`]. Returns `None` if there is nothing to wait for.
    #[must_use]
    pub fn deadline_alarm(&self) -> Option<BorrowedFd<'_>> {
        let deadline = self.deadline.as_ref()?;
        (!deadline.is_met).then(|| deadline.alarm.as_fd())
    }

    /// Returns the time until the deadline, or zero if it has passed. Returns `None` if the VM has
    /// no deadline.
    #[must_use]
    pub fn time_to_deadline(&self) -> Option<Duration> {
        self.deadline.as_ref().map(Deadline::time_left)
    }

    /// Returns the number of deadlines that have passed and taken effect.
    #[must_use]
    pub fn passed_deadline_count(&self) -> u64 {
        self.passed_deadline_count
    }

    /// Replaces the deadline. The time counts from now, in every state of the VM. A deadline
    /// without any field removes the current one.
    ///
    /// If the current deadline has passed, it first takes effect. The VM does not resume by itself.
    ///
    /// # Errors
    ///
    /// Fails without any change to the deadline if the new one is invalid, or if the host refuses a
    /// timer.
    pub fn change_deadline(&mut self, new: DeadlineSpec) -> Result<(), MachineError> {
        let rule = new.rule()?;
        self.meet_deadline();
        let deadline = rule.map(|(after, action)| Deadline::new(after, action));
        self.deadline = deadline.transpose()?;
        let mut spec = self.spec.clone();
        spec.lifecycle.deadline = self.deadline.is_some().then_some(new);
        self.set_spec(spec);
        Ok(())
    }

    /// Returns whether the deadline has passed, so that the guest must not run.
    pub(super) fn has_passed_deadline(&self) -> bool {
        self.time_to_deadline() == Some(Duration::ZERO)
    }

    /// Returns the time limit for a pause of the vCPUs, which ends soon after the deadline. The VM
    /// can then still react before the kernel kills the process.
    pub(super) fn pause_limit(&self) -> Duration {
        self.time_to_deadline()
            .map_or(Duration::MAX, |left| left.saturating_add(PAUSE_TIMEOUT))
    }

    /// Halts the VM if its deadline has passed since the last call.
    pub(super) fn meet_deadline(&mut self) {
        if !self.has_passed_deadline() {
            return;
        }
        let Some(deadline) = self.deadline.as_mut().filter(|deadline| !deadline.is_met) else {
            return;
        };
        deadline.is_met = true;
        let action = deadline.action;
        self.passed_deadline_count = self.passed_deadline_count.saturating_add(1);
        log::warn!("the deadline of the VM has passed");
        if self.halt_at_deadline() {
            // The rest of a stop writes to the disks, and its duration depends on the storage.
            self.drop_kill_timer();
        }
        if action == DeadlineAction::Stop && self.state() != VmState::Stopped {
            self.end(StopReason::Deadline, None);
        }
        if self.state() == VmState::Stopped {
            // The vCPU threads have ended, even if the pause failed.
            self.drop_kill_timer();
        }
    }

    /// Lets the process live, because the guest is halted.
    fn drop_kill_timer(&mut self) {
        if let Some(deadline) = &mut self.deadline {
            deadline.kill_timer = None;
        }
    }

    /// Pauses the VM if it runs, or keeps it paused after a snapshot. Returns whether no vCPU can
    /// run any more.
    fn halt_at_deadline(&mut self) -> bool {
        if matches!(self.state(), VmState::Created | VmState::Stopped) {
            return true;
        }
        let mut result = self.act(Action::Pause);
        // A debugger can continue the guest at a breakpoint of its own.
        if result.is_ok() && self.state() == VmState::Running {
            result = self.perform(Action::Pause);
        }
        result
            .inspect_err(|error| log::warn!("cannot pause the VM at its deadline: {error}"))
            .is_ok()
    }
}

/// Returns the time since the boot of the host, including the time during which it was suspended.
fn now() -> Duration {
    // The kernel never returns a negative time for this clock.
    Duration::try_from(clock_gettime(ClockId::Boottime)).unwrap_or_default()
}

/// Returns a file that is readable from this time on.
fn alarm_at(time: Duration) -> io::Result<OwnedFd> {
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

#[cfg(test)]
mod tests {
    use rustix::event::{PollFd, PollFlags, poll};

    use super::*;

    /// Returns whether the file is readable within this time.
    fn is_readable_within(file: &OwnedFd, limit: Duration) -> bool {
        let limit = Timespec::try_from(limit).unwrap();
        poll(&mut [PollFd::new(file, PollFlags::IN)], Some(&limit)).unwrap() == 1
    }

    #[test]
    fn the_alarm_is_readable_from_the_deadline_on() {
        let deadline = Deadline::new(Duration::from_millis(50), DeadlineAction::Pause).unwrap();
        assert!(!is_readable_within(&deadline.alarm, Duration::ZERO));
        assert!(deadline.time_left() > Duration::ZERO);
        assert!(is_readable_within(&deadline.alarm, Duration::from_secs(60)));
        assert_eq!(deadline.time_left(), Duration::ZERO);
        assert!(is_readable_within(&deadline.alarm, Duration::ZERO));
    }

    #[test]
    fn a_time_of_zero_and_the_longest_time_are_valid() {
        let passed = Deadline::new(Duration::ZERO, DeadlineAction::Stop).unwrap();
        assert!(is_readable_within(&passed.alarm, Duration::from_secs(60)));
        let longest = Duration::from_millis(u64::MAX);
        let distant = Deadline::new(longest, DeadlineAction::Stop).unwrap();
        assert!(!is_readable_within(
            &distant.alarm,
            Duration::from_millis(10)
        ));
        assert!(distant.time_left() > longest / 2);
    }
}
