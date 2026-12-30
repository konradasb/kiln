//! Doorbells without a hypervisor.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Mutex, MutexGuard};

use kiln_event::Event;
use kiln_hypervisor::{Doorbell, DoorbellAddress, DoorbellController, HypervisorError};

/// Signals an event on a write, as KVM does.
#[derive(Debug, Default)]
pub(super) struct Doorbells(Mutex<BTreeMap<u64, Event>>);

impl Doorbells {
    /// Signals the event of the doorbell at this address, if any.
    pub(super) fn ring(&self, address: u64) {
        if let Some(event) = self.lock().get(&address) {
            event.signal().unwrap();
        }
    }

    /// Returns the events by address.
    fn lock(&self) -> MutexGuard<'_, BTreeMap<u64, Event>> {
        self.0.lock().unwrap()
    }
}

/// Returns the address of a doorbell. PCI doorbells are in memory.
fn address(doorbell: Doorbell) -> u64 {
    match doorbell.address {
        DoorbellAddress::Memory(address) => address.as_u64(),
        DoorbellAddress::Port(port) => port.into(),
    }
}

/// Returns an error like those of KVM.
fn refused(kind: io::ErrorKind) -> HypervisorError {
    HypervisorError::Refused {
        action: "change a doorbell",
        source: kind.into(),
    }
}

impl DoorbellController for Doorbells {
    fn add_doorbell(&self, doorbell: Doorbell, event: &Event) -> Result<(), HypervisorError> {
        let mut doorbells = self.lock();
        let address = address(doorbell);
        if doorbells.contains_key(&address) {
            return Err(refused(io::ErrorKind::AlreadyExists));
        }
        doorbells.insert(address, event.try_clone().unwrap());
        Ok(())
    }

    fn remove_doorbell(&self, doorbell: Doorbell, _event: &Event) -> Result<(), HypervisorError> {
        let removed = self.lock().remove(&address(doorbell));
        removed
            .map(drop)
            .ok_or_else(|| refused(io::ErrorKind::NotFound))
    }
}
