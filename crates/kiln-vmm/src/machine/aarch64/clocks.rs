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

use kiln_hypervisor::{ClockReading, HypervisorError, VcpuClock, VcpuState, Vm, counter_frequency};
use kiln_memory::GuestMemory;
use kiln_spec::SavedClock;
use serde::{Deserialize, Serialize};

use super::GuestProcessors;
use crate::PausedVcpus;
use crate::machine::MachineError;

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
    pub(in crate::machine) fn new(
        at: &ClockReading,
        _processors: &GuestProcessors,
        vcpus: Vec<VcpuClock>,
        paused: Duration,
    ) -> Self {
        Self {
            // The limit of a `u64` is more than five centuries after the epoch.
            wall_ns: u64::try_from(at.wall.as_nanos()).unwrap_or(u64::MAX),
            counter_hz: counter_frequency(),
            vcpus: hide_pause(vcpus, paused, counter_frequency()),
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
    paused: Duration,
    _memory: &GuestMemory,
) -> Result<PausedVcpus, MachineError> {
    if paused <= LONGEST_JUMP {
        return Ok(vcpus);
    }
    let now = vm.clock()?;
    let (_, clocks) = vcpus.states(now)?;
    let clocks = hide_pause(clocks, paused, counter_frequency());
    Ok(vcpus.set_clocks(clocks, now)?)
}

/// Returns counters that were read at the end of a pause, without the part of the pause that
/// exceeds [`LONGEST_JUMP`].
fn hide_pause(clocks: Vec<VcpuClock>, paused: Duration, counter_hz: u64) -> Vec<VcpuClock> {
    let ticks = ticks(paused.saturating_sub(LONGEST_JUMP), counter_hz);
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

    /// Returns the clocks of two vCPUs with these virtual counters.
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
                Duration::ZERO,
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
    fn only_a_part_of_a_long_pause_is_visible() {
        let clocks = saved([1_000_000_000, 5]).vcpus;
        let after = |paused| hide_pause(clocks.clone(), paused, 24_000_000);
        assert_eq!(after(LONGEST_JUMP), clocks);
        let longer = after(LONGEST_JUMP + Duration::from_secs(2));
        assert_eq!(longer[0].virtual_counter, 1_000_000_000 - 48_000_000);
        assert_eq!(after(Duration::MAX).len(), 2);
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
