//! The time during which the host did not run the vCPUs, as the guest learns it.
//!
//! After a pause or a restore, the clock of the guest jumps forward. Without further information,
//! Linux attributes this time to the task that was running. The task is then so far ahead of the
//! others that the calculations of the scheduler can overflow. If a task with the highest priority
//! (niceness -20) waits at the same time, this happens after about 29 hours. The scheduler of Linux
//! 6.18 then finds no task that may run, and crashes the guest.
//!
//! KVM has an interface for stolen time. The guest provides a record in its memory for each vCPU,
//! and subtracts the time in it from the run time of its tasks. KVM adds the time for which a vCPU
//! waited for a CPU of the host. This module adds the time of a pause. See decision 0210.

use std::time::Duration;

use kiln_hypervisor::VcpuState;
use kiln_memory::GuestMemory;
use kiln_units::GuestAddress;

/// The model-specific register with the address of the record, `MSR_KVM_STEAL_TIME`.
const RECORD_REGISTER: u32 = 0x4b56_4d03;

/// The bit in the register that enables the record.
const IS_ENABLED: u64 = 1;

/// The bits of the register that are not part of the address. A record is aligned to 64 bytes.
const NOT_ADDRESS: u64 = 0x3f;

/// The shortest time that is reported. A shorter one has no more effect on the scheduler than a busy
/// host, and a VM that is paused only briefly resumes without additional work.
pub(super) const SHORTEST: Duration = Duration::from_secs(1);

/// The records of the vCPUs that have one. The first field of a record is the stolen time in
/// nanoseconds.
#[derive(Clone, Debug)]
pub(super) struct StolenTimeRecords(Vec<GuestAddress>);

impl StolenTimeRecords {
    /// Returns the records of vCPUs with these states.
    pub(super) fn of(states: &[VcpuState]) -> Self {
        let registers = states
            .iter()
            .filter_map(|state| state.model_register(RECORD_REGISTER));
        Self(registers.filter_map(record).collect())
    }

    /// Adds stolen time to all records. No vCPU may be running.
    pub(super) fn add(&self, memory: &GuestMemory, stolen: Duration) {
        if stolen < SHORTEST {
            return;
        }
        // The limit is more than five centuries.
        let stolen = u64::try_from(stolen.as_nanos()).unwrap_or(u64::MAX);
        for record in &self.0 {
            let earlier = memory.read::<u64>(*record);
            // The guest can set any value, so an overflow is possible.
            let result =
                earlier.and_then(|earlier| memory.write(*record, &earlier.wrapping_add(stolen)));
            if let Err(error) = result {
                // The guest has specified an address outside its memory.
                log::debug!("cannot report a pause to a vCPU: {error}");
            }
        }
    }
}

/// Returns the address of the record for this value of the register, unless the guest has disabled
/// it.
fn record(register: u64) -> Option<GuestAddress> {
    (register & IS_ENABLED != 0).then_some(GuestAddress::new(register & !NOT_ADDRESS))
}

#[cfg(test)]
mod tests {
    use kiln_memory::{Backing, RamRange};
    use kiln_units::ByteSize;

    use super::*;

    #[test]
    fn only_an_enabled_record_has_an_address() {
        assert_eq!(record(0x1041), Some(GuestAddress::new(0x1040)));
        assert_eq!(record(0x1040), None);
        assert_eq!(record(0), None);
    }

    #[test]
    fn a_long_pause_is_added_to_all_records() {
        let layout = [RamRange {
            start: GuestAddress::new(0),
            size: ByteSize::from_mib(1),
        }];
        let memory = GuestMemory::new(&layout, Backing::Private).unwrap();
        let [first, second, outside] = [0x1000, 0x2000, 0x4000_0000].map(GuestAddress::new);
        memory.write(first, &5_u64).unwrap();
        memory.write(second, &u64::MAX).unwrap();
        // The guest may specify any address and any value.
        let records = StolenTimeRecords(vec![outside, first, second]);
        records.add(&memory, SHORTEST / 2);
        assert_eq!(memory.read::<u64>(first).unwrap(), 5);
        records.add(&memory, Duration::from_secs(3));
        assert_eq!(memory.read::<u64>(first).unwrap(), 3_000_000_005);
        assert_eq!(memory.read::<u64>(second).unwrap(), 2_999_999_999);
    }
}
