//! The removal of devices that the guest has released, and the disks among them whose overlays are
//! incomplete.

use std::collections::BTreeMap;

use crate::MachineError;
use crate::lifecycle::Vm;
use crate::machine::Parts;

impl Vm {
    /// Removes the devices that the guest has ejected, with or without a request. During a
    /// snapshot or a debugger session, the devices stay until its end. If the overlay of a disk is
    /// incomplete, the devices stay until an event reports that the overlay was written.
    pub(in crate::lifecycle) fn remove_ejected(&mut self) {
        if !self.spec.lifecycle.hotplug || self.is_being_saved() || self.has_debugger() {
            return;
        }
        let ejected = self.parts_mut().map_or_default(Parts::take_ejected);
        if ejected.is_empty() {
            return;
        }
        let mut removal = None;
        self.with_paused_vcpus(|parts| removal = Some(parts.unplug(ejected)));
        if let Some(removal) = removal {
            let errors = removal.finish(self.parts());
            self.note_lost_writes(errors);
        }
    }

    /// Records the removed disks whose overlays lack the last writes.
    pub(super) fn note_lost_writes(&mut self, errors: Vec<MachineError>) {
        for error in errors {
            if let MachineError::LastWritesLost { id, .. } = &error {
                self.lost_writes.insert(id.clone(), error);
            }
        }
    }

    /// Returns the removed disks whose overlays lack writes that the guest had not flushed, with
    /// the ID and the error of each. A disk is no longer included after a device with its ID was
    /// added.
    #[must_use]
    pub fn lost_writes(&self) -> &BTreeMap<String, MachineError> {
        &self.lost_writes
    }

    /// Does the same as [`Self::remove_ejected`], but waits for the overlays, for an operation that
    /// needs the final list of devices.
    pub(in crate::lifecycle) fn remove_all_ejected(&mut self) {
        self.remove_ejected();
        // The guest may have ejected another disk while the first overlay was written. It is paused
        // now, so the next round finds all of its disks.
        while self.parts_mut().is_some_and(Parts::await_writes_of_ejected) {
            self.remove_ejected();
        }
    }
}
