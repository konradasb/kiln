//! The counters of a vCPU.
//!
//! KVM has one offset per counter for the whole VM. A write to a counter of one vCPU therefore
//! changes the counters of all vCPUs, and they remain synchronised.

use super::super::vcpu::KvmVcpu;
use super::vcpu::{read_register, write_register};
use crate::aarch64::host_counter;
use crate::{ClockReading, HypervisorError, RegisterId, VcpuClock};

impl KvmVcpu {
    /// Returns the counters of the vCPU, as they were at the instant `at`.
    pub(in crate::kvm) fn read_clock(
        &self,
        at: &ClockReading,
    ) -> Result<VcpuClock, HypervisorError> {
        let counter = |id| {
            let value = read_register(&self.file, id)?;
            Ok::<_, HypervisorError>(value.wrapping_sub(ticks_since(at)))
        };
        Ok(VcpuClock {
            virtual_counter: counter(RegisterId::VIRTUAL_COUNTER)?,
            // KVM lacks this register if it does not support an offset for the counter.
            physical_counter: counter(RegisterId::PHYSICAL_COUNTER).ok(),
        })
    }

    /// Sets the counters of all vCPUs, so that they had the value `clock` at the instant `at`.
    pub(in crate::kvm) fn write_clock(
        &self,
        clock: &VcpuClock,
        at: &ClockReading,
    ) -> Result<(), HypervisorError> {
        let set = |id, value: u64| {
            let value = value.wrapping_add(ticks_since(at));
            write_register(&self.file, id, &value.to_le_bytes())
        };
        set(RegisterId::VIRTUAL_COUNTER, clock.virtual_counter)?;
        clock
            .physical_counter
            .map_or(Ok(()), |value| set(RegisterId::PHYSICAL_COUNTER, value))
    }
}

/// Returns the ticks of the host's counter since an earlier instant.
fn ticks_since(at: &ClockReading) -> u64 {
    host_counter().wrapping_sub(at.host_counter)
}
