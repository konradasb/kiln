//! A read-only memory controller for tests without KVM.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Mutex, MutexGuard, PoisonError};

use kiln_hypervisor::{HypervisorError, ReadOnlyMemoryController};
use kiln_memory::GuestMemory;
use kiln_units::GuestAddress;

/// Records the read-only memory that a guest would have.
#[derive(Debug, Default)]
pub struct ShownMemory(Mutex<BTreeMap<GuestAddress, GuestMemory>>);

impl ShownMemory {
    /// Reads as a guest does. Returns `None` if no memory starts at this address, where a guest
    /// would cause a VM exit.
    #[must_use]
    pub fn read(&self, start: GuestAddress, size: usize) -> Option<Vec<u8>> {
        let mut bytes = vec![0; size];
        let ranges = self.ranges();
        ranges.get(&start)?.read_bytes(start, &mut bytes).ok()?;
        Some(bytes)
    }

    /// Locks the memory, by start address.
    fn ranges(&self) -> MutexGuard<'_, BTreeMap<GuestAddress, GuestMemory>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Returns the error of a hypervisor that refuses a change.
fn refused(action: &'static str, kind: io::ErrorKind) -> HypervisorError {
    HypervisorError::Refused {
        action,
        source: kind.into(),
    }
}

impl ReadOnlyMemoryController for ShownMemory {
    fn add_read_only_memory(&self, memory: &GuestMemory) -> Result<(), HypervisorError> {
        let mut ranges = self.ranges();
        for (range, _) in memory.regions() {
            if ranges.insert(range.start, memory.clone()).is_some() {
                return Err(refused("add memory", io::ErrorKind::AlreadyExists));
            }
        }
        Ok(())
    }

    fn remove_read_only_memory(&self, memory: &GuestMemory) -> Result<(), HypervisorError> {
        let mut ranges = self.ranges();
        for (range, _) in memory.regions() {
            if ranges.remove(&range.start).is_none() {
                return Err(refused("remove memory", io::ErrorKind::NotFound));
            }
        }
        Ok(())
    }
}
