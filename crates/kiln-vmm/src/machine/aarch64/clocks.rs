//! The clocks of a saved guest.
//!
//! The clocks stop at the save, and start only when the guest runs again. A restored machine that
//! has not run can therefore be saved again with the same clocks.
//!
//! Linux on aarch64 has no notification for a pause, unlike a guest of KVM on x86-64. Its watchdogs
//! report a stuck processor if the counter advances by 20 s at once. If the counter advances by
//! more than about an hour, the scheduler clock of Linux overflows, and tasks can stop running. The
//! counter therefore advances by a limited time only. See decision 0116.

use std::time::Duration;

use kiln_hypervisor::{
    ClockReading, HypervisorError, VcpuClock, VcpuState, Vm, counter_frequency, host_counter,
};
use kiln_memory::GuestMemory;
use kiln_spec::SavedClock;
use serde::{Deserialize, Serialize};

use super::GuestProcessors;
use crate::PausedVcpus;
use crate::machine::MachineError;
use crate::machine::host_sleep::PauseLength;

/// The longest time by which the counters advance at once.
const LONGEST_JUMP: Duration = Duration::from_secs(10);

/// The values of all clocks of a guest at the same moment.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::machine) struct SavedClocks {
    /// The wall clock of the host, in nanoseconds since the Unix epoch.
    wall_ns: u64,
    /// The frequency of the counters. A guest reads it once during its boot, and no processor can
    /// scale its counters for a guest.
    counter_hz: u64,
    /// The counters of the vCPUs, by index.
    vcpus: Vec<VcpuClock>,
}

/// The start of a pause, as a value of the counter of the host.
///
/// The counters of the guest are set back by the length of the pause. The monotonic clock of the
/// host is not suitable to measure it: Linux corrects the rate of this clock, and stops it while
/// the host is suspended. After a pause of some days, the counters could be behind the last value
/// that the guest has read.
#[derive(Clone, Copy, Debug)]
pub(in crate::machine) struct PauseStart {
    /// The counter of the host.
    counter: u64,
}

/// The clocks of a guest that has not run since it was saved.
#[derive(Clone, Debug)]
pub(in crate::machine) struct StoppedClocks {
    /// The saved values.
    pub(in crate::machine) saved: SavedClocks,
    /// The time of the clocks after the restore.
    mode: SavedClock,
}

impl SavedClocks {
    /// Returns the values for the counters of the vCPUs, read together with the wall clock after a
    /// pause of this length.
    ///
    /// The values are those at the start of the pause. The restore can thus limit the time of the
    /// pause and the time until the restore together.
    pub(in crate::machine) fn new(
        at: &ClockReading,
        _processors: &GuestProcessors,
        vcpus: Vec<VcpuClock>,
        pause: PauseLength,
    ) -> Self {
        let wall = at.wall.saturating_sub(pause.total());
        Self {
            // The limit of a `u64` is more than five centuries after the epoch.
            wall_ns: u64::try_from(wall.as_nanos()).unwrap_or(u64::MAX),
            counter_hz: counter_frequency(),
            vcpus: set_back(vcpus, pause.counted, counter_frequency()),
        }
    }

    /// Checks that there is a clock for each vCPU, and that the counters of this host have the same
    /// frequency.
    ///
    /// # Errors
    ///
    /// Fails if the saved values are invalid, or if the frequency differs.
    pub(in crate::machine) fn check(&self, vcpu_count: u32) -> Result<(), MachineError> {
        if u32::try_from(self.vcpus.len()) != Ok(vcpu_count) {
            return Err(MachineError::WrongState {
                problem: "the number of clocks differs from the number of vCPUs",
            });
        }
        check_frequency(self.counter_hz)
    }

    /// Returns the counters of the vCPUs after this time has passed.
    fn vcpus_after(&self, passed: Duration) -> Vec<VcpuClock> {
        let ticks = ticks(passed.min(LONGEST_JUMP), self.counter_hz);
        // The state can contain any counter value, so an overflow is possible.
        change(self.vcpus.clone(), |counter| counter.wrapping_add(ticks))
    }
}

/// Checks that the counters of this host have the frequency `guest_hz`.
///
/// # Errors
///
/// Fails if the frequency differs.
pub(super) fn check_frequency(guest_hz: u64) -> Result<(), MachineError> {
    let host_hz = counter_frequency();
    if guest_hz == host_hz {
        return Ok(());
    }
    let khz = |hz: u64| u32::try_from(hz / 1000).unwrap_or(u32::MAX);
    Err(HypervisorError::CounterFrequency {
        guest_khz: khz(guest_hz),
        host_khz: khz(host_hz),
    }
    .into())
}

/// Limits the effect of a pause of this length on the guest. The returned vCPUs must run
/// immediately.
pub(in crate::machine) fn end_pause(
    vm: &dyn Vm,
    vcpus: PausedVcpus,
    pause: PauseLength,
    _memory: &GuestMemory,
) -> Result<PausedVcpus, MachineError> {
    if pause.total().min(LONGEST_JUMP) == pause.counted {
        return Ok(vcpus);
    }
    let now = vm.clock()?;
    let (_, clocks) = vcpus.states(now)?;
    let clocks = after_pause(clocks, pause, counter_frequency());
    Ok(vcpus.set_clocks(clocks, now)?)
}

/// Returns the counters after a pause, which have advanced by the counted part of it, with the
/// advance that the guest is to see: the whole pause, but at most [`LONGEST_JUMP`].
fn after_pause(clocks: Vec<VcpuClock>, pause: PauseLength, counter_hz: u64) -> Vec<VcpuClock> {
    let advance = pause.total().min(LONGEST_JUMP);
    let hidden = pause.counted.saturating_sub(advance);
    let missing = ticks(advance.saturating_sub(pause.counted), counter_hz);
    let clocks = set_back(clocks, hidden, counter_hz);
    // A guest of a Mac can have any counter value after a restore, so an overflow is possible.
    change(clocks, |counter| counter.wrapping_add(missing))
}

impl PauseStart {
    /// Returns the start of a pause that starts now.
    pub(in crate::machine) fn now() -> Self {
        Self {
            counter: host_counter(),
        }
    }

    /// Returns the length of the pause until now.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "the type for x86-64 is `Instant`, whose method has the same signature"
    )]
    pub(in crate::machine) fn elapsed(&self) -> Duration {
        time_of(
            host_counter().saturating_sub(self.counter),
            counter_frequency(),
        )
    }
}

/// Returns the time of this number of ticks, rounded down.
fn time_of(ticks: u64, counter_hz: u64) -> Duration {
    let nanoseconds = u128::from(ticks).saturating_mul(1_000_000_000);
    let nanoseconds = nanoseconds.checked_div(counter_hz.into());
    Duration::from_nanos_u128(nanoseconds.unwrap_or(0))
}

/// Returns counters that are earlier by this time.
fn set_back(clocks: Vec<VcpuClock>, time: Duration, counter_hz: u64) -> Vec<VcpuClock> {
    let ticks = ticks(time, counter_hz);
    change(clocks, |counter| counter.wrapping_sub(ticks))
}

/// Returns the number of ticks in this time.
fn ticks(time: Duration, counter_hz: u64) -> u64 {
    let ticks = time.as_nanos().saturating_mul(counter_hz.into()) / 1_000_000_000;
    // With 1 GHz, the limit is more than five centuries.
    u64::try_from(ticks).unwrap_or(u64::MAX)
}

/// Returns the clocks with changed counters.
fn change(clocks: Vec<VcpuClock>, change: impl Fn(u64) -> u64) -> Vec<VcpuClock> {
    let clocks = clocks.into_iter().map(|clock| VcpuClock {
        virtual_counter: change(clock.virtual_counter),
        physical_counter: clock.physical_counter.map(&change),
    });
    clocks.collect()
}

impl StoppedClocks {
    /// Returns the clocks of a guest. The states of the vCPUs have no effect.
    pub(in crate::machine) fn new(
        saved: SavedClocks,
        mode: SavedClock,
        _states: &[VcpuState],
    ) -> Self {
        Self { saved, mode }
    }

    /// Starts the clocks. The returned vCPUs must run immediately.
    pub(in crate::machine) fn start(
        &self,
        vm: &dyn Vm,
        vcpus: PausedVcpus,
        _memory: &GuestMemory,
    ) -> Result<PausedVcpus, MachineError> {
        let now = vm.clock()?;
        let passed = match self.mode {
            SavedClock::CatchUp => now
                .wall
                .saturating_sub(Duration::from_nanos(self.saved.wall_ns)),
            SavedClock::Continue => Duration::ZERO,
        };
        Ok(vcpus.set_clocks(self.saved.vcpus_after(passed), now)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the clocks of two vCPUs with these virtual counters, at 1000 s and with 24 MHz.
    fn saved(counters: [u64; 2]) -> SavedClocks {
        let clock = |virtual_counter| VcpuClock {
            virtual_counter,
            physical_counter: Some(7),
        };
        let at = ClockReading {
            wall: Duration::from_secs(1000),
            host_counter: 5,
        };
        SavedClocks {
            counter_hz: 24_000_000,
            ..SavedClocks::new(
                &at,
                &GuestProcessors::default(),
                counters.map(clock).to_vec(),
                PauseLength::default(),
            )
        }
    }

    #[test]
    fn all_counters_advance_by_the_same_time() {
        let saved = saved([100, u64::MAX]);
        let later = saved.vcpus_after(Duration::from_secs(3));
        let counters = later
            .iter()
            .map(|clock| (clock.virtual_counter, clock.physical_counter));
        let expected = [
            (72_000_100, Some(72_000_007)),
            (71_999_999, Some(72_000_007)),
        ];
        assert!(counters.eq(expected));
        assert_eq!(saved.vcpus_after(Duration::ZERO), saved.vcpus);
        // The jump is limited.
        assert_eq!(
            saved.vcpus_after(Duration::from_hours(1)),
            saved.vcpus_after(LONGEST_JUMP)
        );
        // No state causes a panic.
        let odd = SavedClocks {
            counter_hz: u64::MAX,
            ..saved
        };
        assert_eq!(odd.vcpus_after(Duration::MAX).len(), 2);
    }

    #[test]
    fn a_pause_before_a_snapshot_is_a_part_of_the_time_until_the_restore() {
        let hz = counter_frequency();
        let clock = VcpuClock {
            virtual_counter: 100 * hz,
            physical_counter: None,
        };
        let at = ClockReading {
            wall: Duration::from_secs(1000),
            host_counter: 5,
        };
        let pause = PauseLength {
            counted: Duration::from_secs(30),
            asleep: Duration::from_secs(200),
        };
        let saved = SavedClocks::new(&at, &GuestProcessors::default(), vec![clock], pause);
        // The counter stood still while the host slept, but the wall clock did not.
        assert_eq!(saved.vcpus[0].virtual_counter, 70 * hz);
        assert_eq!(saved.wall_ns, 770_000_000_000);
        // A longer pause than the uptime of the host is impossible, but causes no panic.
        let processors = GuestProcessors::default();
        let pause = PauseLength {
            counted: Duration::MAX,
            asleep: Duration::MAX,
        };
        let odd = SavedClocks::new(&at, &processors, vec![clock], pause);
        assert_eq!(odd.wall_ns, 0);
    }

    #[test]
    fn the_counter_advances_by_a_pause_and_a_sleep_up_to_the_limit() {
        /// The value of the counter at the start of the pause, in seconds.
        const START: u64 = 1000;

        let seconds = Duration::from_secs;
        for (counted, asleep, expected) in [
            (0, 0, 0),
            (3, 0, 3),
            (30, 0, 10),
            (0, 7, 7),
            (0, 3600, 10),
            (4, 5, 9),
            (4, 3600, 10),
            (30, 3600, 10),
        ] {
            let pause = PauseLength {
                counted: seconds(counted),
                asleep: seconds(asleep),
            };
            // The counter does not include the sleep.
            let clock = VcpuClock {
                virtual_counter: (START + counted) * 24_000_000,
                physical_counter: None,
            };
            let clocks = after_pause(vec![clock], pause, 24_000_000);
            let advance = clocks[0].virtual_counter / 24_000_000 - START;
            assert_eq!(advance, expected, "{pause:?}");
        }
    }

    #[test]
    fn a_guest_never_reads_an_earlier_counter_after_a_pause() {
        let day = 24 * 60 * 60;
        for (hz, ticks) in [
            (24_000_000, 30 * day * 24_000_000 + 1),
            (1_000_000_000, 7),
            (1_050_000_000, 365 * day * 1_050_000_000 + 13),
        ] {
            let paused = time_of(ticks, hz);
            let hidden = super::ticks(paused, hz);
            assert!(
                hidden <= ticks && ticks - hidden <= 2,
                "{hidden} of {ticks}"
            );
        }
        assert_eq!(time_of(5, 0), Duration::ZERO);
        let start = PauseStart::now();
        std::thread::sleep(Duration::from_millis(20));
        assert!(start.elapsed() >= Duration::from_millis(19));
    }

    #[test]
    fn a_host_needs_the_same_frequency() {
        let host = SavedClocks {
            counter_hz: counter_frequency(),
            ..saved([0, 0])
        };
        assert!(host.check(2).is_ok());
        assert!(host.check(1).is_err());
        let other = SavedClocks {
            counter_hz: counter_frequency() + 1_000_000,
            ..host
        };
        let error = other.check(2).unwrap_err();
        assert!(matches!(
            error,
            MachineError::Hypervisor(HypervisorError::CounterFrequency { .. })
        ));
    }
}
