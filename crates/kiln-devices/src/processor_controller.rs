//! The registers for the hotplug of vCPUs.
//!
//! Each vCPU has a register of one byte. The VMM reports additional vCPUs and requests removals
//! with an interrupt. The ACPI code of the guest then reads the registers, and notifies the
//! processor driver. After the driver has taken a vCPU offline, the ACPI code writes to the
//! register of the vCPU, and the VMM stops it.
//!
//! The controller only decides which vCPUs the guest may use. The VMM enforces this.

use std::fmt::Debug;
use std::sync::{Mutex, MutexGuard, PoisonError};

use kiln_bus::{BusDevice, BusRange};
use serde::{Deserialize, Serialize};

use crate::InterruptLine;
use crate::registers::{self, ByteRegisters};

/// The receiver of removals. A vCPU thread calls it, so it must not wait for a vCPU.
pub trait RemovalObserver: Debug + Send + Sync {
    /// The guest has released a vCPU that the VMM requested.
    fn vcpu_released(&self);
}

/// The state of one vCPU, as a set of flags.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
struct VcpuFlags(u8);

impl VcpuFlags {
    /// The guest may use the vCPU.
    const USABLE: Self = Self(ProcessorController::USABLE);

    /// The vCPU is new, and the guest has not read this yet.
    const ADDED: Self = Self(ProcessorController::ADDED);

    /// The removal of the vCPU is requested, and the guest has not read this yet.
    const REQUESTED: Self = Self(ProcessorController::REQUESTED);

    /// The guest has not released the vCPU since the last request. The guest cannot read this
    /// flag.
    const LEAVING: Self = Self(1 << 7);

    /// The flags that the guest can read.
    const READABLE: Self = Self(Self::USABLE.0 | Self::ADDED.0 | Self::REQUESTED.0);

    /// Returns the flags of the vCPU with this index at the boot of a guest with `count` vCPUs.
    fn at_boot(index: usize, count: usize) -> Self {
        if index < count {
            Self::USABLE
        } else {
            Self::default()
        }
    }

    /// Returns whether one of the flags is set.
    fn has(self, flags: Self) -> bool {
        self.0 & flags.0 != 0
    }

    /// Sets flags.
    fn set(&mut self, flags: Self) {
        self.0 |= flags.0;
    }

    /// Clears flags.
    fn clear(&mut self, flags: Self) {
        self.0 &= !flags.0;
    }
}

/// The state of a [`ProcessorController`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessorControllerState {
    /// The requested number of vCPUs. The guest is to use the first ones.
    count: usize,
    /// The vCPUs, by index.
    vcpus: Vec<VcpuFlags>,
}

impl ProcessorControllerState {
    /// Returns the state at the boot of a guest that uses the first `count` of `possible` vCPUs.
    #[must_use]
    pub fn at_boot(count: u32, possible: u32) -> Self {
        let count = usize::try_from(count).unwrap_or(usize::MAX);
        Self {
            count,
            vcpus: (0..possible)
                .filter_map(|index| usize::try_from(index).ok())
                .map(|index| VcpuFlags::at_boot(index, count))
                .collect(),
        }
    }

    /// Returns whether the state belongs to a machine with this many vCPUs, of which the guest is
    /// to use the first `count`.
    #[must_use]
    pub fn is_of(&self, count: u32, possible: u32) -> bool {
        let first = self.vcpus.first();
        u32::try_from(self.count) == Ok(count)
            && u32::try_from(self.vcpus.len()) == Ok(possible)
            && first.is_some_and(|first| first.has(VcpuFlags::USABLE))
    }

    /// Returns the address range of the registers at this address.
    #[must_use]
    pub fn registers_at(&self, start: u64) -> BusRange {
        let possible = u32::try_from(self.vcpus.len()).unwrap_or(u32::MAX);
        ProcessorController::at(start, possible)
    }
}

/// The hotplug registers of the vCPUs.
#[derive(Debug)]
pub struct ProcessorController {
    /// The state of the vCPUs.
    state: Mutex<ProcessorControllerState>,
    /// The interrupt line for new events.
    line: Box<dyn InterruptLine>,
    /// The receiver of removals.
    observer: Box<dyn RemovalObserver>,
}

impl ProcessorController {
    /// The maximum number of vCPUs, and thus the maximum size of the registers in bytes.
    pub const CAPACITY: u64 = 255;

    /// The first of the I/O ports on x86-64.
    pub const FIRST_PORT: u64 = 0x700;

    /// The flag of a vCPU that the guest may use.
    pub const USABLE: u8 = 1 << 0;

    /// The flag of a new vCPU. The guest clears it by writing the same value.
    pub const ADDED: u8 = 1 << 1;

    /// The flag of a requested removal. The guest clears it by writing the same value.
    pub const REQUESTED: u8 = 1 << 2;

    /// The value that the guest writes to release a vCPU.
    pub const RELEASE: u8 = 1 << 3;

    /// Returns the address range of the registers for this many vCPUs at this address.
    #[must_use]
    pub fn at(start: u64, possible: u32) -> BusRange {
        BusRange {
            start,
            size: u64::from(possible).min(Self::CAPACITY),
        }
    }

    /// Returns registers with this state. The caller must call [`Self::interrupt_again`] after a
    /// restore, once the interrupt controller has its state.
    #[must_use]
    pub fn new(
        state: ProcessorControllerState,
        line: Box<dyn InterruptLine>,
        observer: Box<dyn RemovalObserver>,
    ) -> Self {
        Self {
            state: Mutex::new(state),
            line,
            observer,
        }
    }

    /// Requests the guest to use the first `count` vCPUs. The guest may use additional ones at
    /// once, but keeps the others until it releases them. A repeated request notifies the guest
    /// again.
    pub fn request(&self, count: usize) {
        let mut state = self.state();
        state.count = count;
        for (index, vcpu) in state.vcpus.iter_mut().enumerate() {
            let is_wanted = index < count;
            if is_wanted && !vcpu.has(VcpuFlags::USABLE) {
                *vcpu = VcpuFlags::USABLE;
                vcpu.set(VcpuFlags::ADDED);
            } else if is_wanted {
                // The guest may have read the request without having cleared it yet. The vCPU
                // therefore remains marked as leaving, so that the guest gets it back if it
                // releases it.
                vcpu.clear(VcpuFlags::REQUESTED);
            } else if vcpu.has(VcpuFlags::USABLE) {
                vcpu.set(VcpuFlags::REQUESTED);
                vcpu.set(VcpuFlags::LEAVING);
            }
        }
        drop(state);
        self.line.raise();
    }

    /// Returns whether the guest may use the vCPU with this index.
    #[must_use]
    pub fn is_usable(&self, index: usize) -> bool {
        let state = self.state();
        let vcpu = state.vcpus.get(index);
        vcpu.is_some_and(|vcpu| vcpu.has(VcpuFlags::USABLE))
    }

    /// Returns the number of vCPUs that the guest may use.
    #[must_use]
    pub fn usable_count(&self) -> usize {
        let state = self.state();
        let vcpus = state.vcpus.iter();
        vcpus.filter(|vcpu| vcpu.has(VcpuFlags::USABLE)).count()
    }

    /// Prepares the boot of a new guest, which has the requested number of vCPUs.
    pub fn reset(&self) {
        let mut state = self.state();
        let count = state.count;
        for (index, vcpu) in state.vcpus.iter_mut().enumerate() {
            *vcpu = VcpuFlags::at_boot(index, count);
        }
    }

    /// Returns the state for a snapshot.
    #[must_use]
    pub fn saved_state(&self) -> ProcessorControllerState {
        self.state().clone()
    }

    /// Reports the pending events again after a restore.
    pub fn interrupt_again(&self) {
        let state = self.state();
        let unread = VcpuFlags(Self::ADDED | Self::REQUESTED);
        let has_events = state.vcpus.iter().any(|vcpu| vcpu.has(unread));
        drop(state);
        if has_events {
            self.line.raise();
        }
    }

    /// Locks the state. No thread panics while it holds the lock.
    fn state(&self) -> MutexGuard<'_, ProcessorControllerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ByteRegisters for ProcessorController {
    fn read_register(&self, offset: u64) -> u8 {
        let index = usize::try_from(offset).unwrap_or(usize::MAX);
        let state = self.state();
        let vcpu = state.vcpus.get(index);
        vcpu.map_or(0, |vcpu| vcpu.0 & VcpuFlags::READABLE.0)
    }

    fn write_register(&self, offset: u64, value: u8) {
        let index = usize::try_from(offset).unwrap_or(usize::MAX);
        let mut state = self.state();
        let is_wanted = index < state.count;
        let Some(vcpu) = state.vcpus.get_mut(index) else {
            return;
        };
        vcpu.clear(VcpuFlags(value & (Self::ADDED | Self::REQUESTED)));
        // The guest cannot release a vCPU without a request. Each request therefore causes at most
        // one event.
        if value & Self::RELEASE == 0 || !vcpu.has(VcpuFlags::LEAVING) {
            return;
        }
        if is_wanted {
            // The VMM has withdrawn the request in the meantime, so the guest gets the vCPU back.
            *vcpu = VcpuFlags::USABLE;
            vcpu.set(VcpuFlags::ADDED);
            drop(state);
            self.line.raise();
        } else {
            *vcpu = VcpuFlags::default();
            drop(state);
            self.observer.vcpu_released();
        }
    }
}

impl BusDevice for ProcessorController {
    fn read(&self, offset: u64, data: &mut [u8]) {
        registers::read(self, offset, data);
    }

    fn write(&self, offset: u64, data: &[u8]) {
        registers::write(self, offset, data);
    }
}

#[cfg(test)]
mod tests;
