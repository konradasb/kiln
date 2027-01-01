//! The clocks of a saved guest.
//!
//! The clocks stop at the save, and start only when the guest runs again. A restored machine that
//! has not run can therefore be saved again with the same clocks.

use std::time::{Duration, Instant};

use kiln_hypervisor::{ClockReading, VcpuClock, VcpuState, Vm};
use kiln_memory::GuestMemory;
use kiln_spec::SavedClock;
use serde::{Deserialize, Serialize};

use super::GuestProcessors;
use super::stolen_time::{self, StolenTimeRecords};
use crate::PausedVcpus;
use crate::machine::MachineError;
use crate::machine::host_sleep::PauseLength;

/// The values of all clocks of a guest at the same moment.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::machine) struct SavedClocks {
    /// The paravirtual clock of KVM, in nanoseconds.
    guest_ns: u64,
    /// The wall clock of the host, in nanoseconds since the Unix epoch.
    wall_ns: u64,
    /// The TSC frequency.
    pub(super) tsc_khz: u32,
    /// The clocks of the vCPUs, by index.
    vcpus: Vec<VcpuClock>,
    /// The length of the pause before the save, in nanoseconds, if it was long. The clocks include
    /// this time, but the guest has not been notified of it yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paused_ns: Option<u64>,
}

/// The start of a pause. The guest only learns the length of the pause, so the clock can be another
/// one than those of the guest.
pub(in crate::machine) type PauseStart = Instant;

/// The clocks of a guest that has not run since it was saved.
#[derive(Clone, Debug)]
pub(in crate::machine) struct StoppedClocks {
    /// The saved values.
    pub(in crate::machine) saved: SavedClocks,
    /// The time of the clocks after the restore.
    mode: SavedClock,
    /// The records in the guest memory for the time that the guest has missed.
    records: StolenTimeRecords,
}

impl SavedClocks {
    /// Returns the values for the clocks of the vCPUs, read together with the clock of the VM after
    /// a pause of this length.
    pub(in crate::machine) fn new(
        at: &ClockReading,
        processors: &GuestProcessors,
        vcpus: Vec<VcpuClock>,
        pause: PauseLength,
    ) -> Self {
        let paused = pause.total();
        Self {
            paused_ns: (paused >= stolen_time::SHORTEST).then(|| nanoseconds(paused)),
            ..Self::with_frequency(at, processors.tsc_khz, vcpus)
        }
    }

    /// Returns the values for vCPUs with this TSC frequency.
    fn with_frequency(at: &ClockReading, tsc_khz: u32, vcpus: Vec<VcpuClock>) -> Self {
        Self {
            guest_ns: nanoseconds(at.guest),
            wall_ns: nanoseconds(at.wall),
            tsc_khz,
            vcpus,
            paused_ns: None,
        }
    }

    /// Checks that there is a clock for each vCPU, and that the frequency is valid.
    ///
    /// # Errors
    ///
    /// Fails if the saved values are invalid.
    pub(in crate::machine) fn check(&self, vcpu_count: u32) -> Result<(), MachineError> {
        let problem = if u32::try_from(self.vcpus.len()) != Ok(vcpu_count) {
            "the number of clocks differs from the number of vCPUs"
        } else if self.tsc_khz == 0 {
            "the TSC frequency is zero"
        } else {
            return Ok(());
        };
        Err(MachineError::WrongState { problem })
    }

    /// Returns the clocks of the vCPUs for a later value of the paravirtual clock. All clocks
    /// advance by the same time.
    fn vcpus_at(&self, guest: Duration) -> Vec<VcpuClock> {
        let passed = guest.saturating_sub(Duration::from_nanos(self.guest_ns));
        let ticks = passed.as_nanos().saturating_mul(self.tsc_khz.into()) / 1_000_000;
        // The limit is more than a century.
        let ticks = u64::try_from(ticks).unwrap_or(u64::MAX);
        let clocks = self.vcpus.iter().map(|clock| VcpuClock {
            // A guest can set any counter value, so an overflow is possible.
            time_stamp_counter: clock.time_stamp_counter.wrapping_add(ticks),
            ..*clock
        });
        clocks.collect()
    }
}

/// Returns the nanoseconds in this time. The limit of a `u64` is more than five centuries.
fn nanoseconds(time: Duration) -> u64 {
    u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)
}

/// Ends a pause of this length. The clocks continued during the pause, so they need no change. The
/// guest learns the length of a long pause.
pub(in crate::machine) fn end_pause(
    vm: &dyn Vm,
    vcpus: PausedVcpus,
    pause: PauseLength,
    memory: &GuestMemory,
) -> Result<PausedVcpus, MachineError> {
    let paused = pause.total();
    if paused >= stolen_time::SHORTEST {
        let (states, _) = vcpus.states(vm.clock()?)?;
        StolenTimeRecords::of(&states).add(memory, paused);
    }
    Ok(vcpus)
}

impl StoppedClocks {
    /// Returns the clocks of vCPUs with these states.
    pub(in crate::machine) fn new(
        saved: SavedClocks,
        mode: SavedClock,
        states: &[VcpuState],
    ) -> Self {
        Self {
            saved,
            mode,
            records: StolenTimeRecords::of(states),
        }
    }

    /// Starts the clocks, and informs the guest of the time that it has missed. The returned vCPUs
    /// must run immediately.
    pub(in crate::machine) fn start(
        &self,
        vm: &dyn Vm,
        vcpus: PausedVcpus,
        memory: &GuestMemory,
    ) -> Result<PausedVcpus, MachineError> {
        let since = match self.mode {
            SavedClock::CatchUp => Some(Duration::from_nanos(self.saved.wall_ns)),
            SavedClock::Continue => None,
        };
        vm.set_clock(Duration::from_nanos(self.saved.guest_ns), since)?;
        let now = vm.clock()?;
        let paused = Duration::from_nanos(self.saved.paused_ns.unwrap_or(0));
        let saved = Duration::from_nanos(self.saved.guest_ns);
        let missed = now.guest.saturating_sub(saved).saturating_add(paused);
        self.records.add(memory, missed);
        Ok(vcpus.set_clocks(self.saved.vcpus_at(now.guest), now)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_clocks_advance_by_the_same_time() {
        let clock = |time_stamp_counter| VcpuClock {
            time_stamp_counter,
            timer_deadline: 77,
        };
        let at = ClockReading {
            guest: Duration::from_secs(10),
            wall: Duration::from_secs(1000),
            host_counter: 5,
        };
        let saved = SavedClocks::with_frequency(&at, 2_000_000, vec![clock(100), clock(u64::MAX)]);
        let later = saved.vcpus_at(Duration::from_secs(13));
        assert_eq!(later, [clock(6_000_000_100), clock(5_999_999_999)]);
        // The clock of a VM never runs backwards.
        assert_eq!(saved.vcpus_at(Duration::from_secs(9)), saved.vcpus);
        // No state causes a panic.
        let odd = SavedClocks {
            tsc_khz: u32::MAX,
            ..saved
        };
        assert_eq!(odd.vcpus_at(Duration::MAX).len(), 2);
    }
}
