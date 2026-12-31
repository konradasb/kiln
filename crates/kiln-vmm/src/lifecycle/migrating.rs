//! The handover of a VM to the destination of its migration.
//!
//! The first part of a migration is that of a snapshot, see [`saving`](super::saving). When the
//! destination has all contents, this thread decides whether the VM is released. From then on, only
//! the destination may run the guest, and a cancellation has no effect.

use kiln_migration::{GuestState, Handover, MigrationError};
use kiln_snapshot::Description;

use super::saving::{Afterwards, Owner, Purpose};
use super::{Phase, Stop, StopReason, Vm};
use crate::MachineError;
use crate::migration::UnreleasedVm;
use crate::snapshot::{Saved, SnapshotError};

impl Vm {
    /// Checks that a new setting, such as a rate limit, a network policy or a deadline, applies
    /// wherever the guest continues. Callers of the methods that change settings must call this
    /// method first.
    ///
    /// # Errors
    ///
    /// Fails while the VM is paused for a migration. The destination then uses the previous
    /// settings, which it receives with the state of the guest. After a migration with an unknown
    /// result, changes are possible again, because the guest may have to continue here.
    pub fn check_settings_can_change(&self) -> Result<(), SnapshotError> {
        match &self.phase {
            Phase::Saving(saving)
                if saving.purpose == Purpose::Migration && saving.owner != Owner::Unknown =>
            {
                Err(SnapshotError::SettingsSent)
            }
            _ => Ok(()),
        }
    }

    /// Unlocks the disk images, and releases the VM to the destination.
    pub(super) fn release_vm(&mut self, vm: UnreleasedVm) {
        let id = vm.description.id;
        let Phase::Saving(saving) = &mut self.phase else {
            // The migration was cancelled. The destination learns this from the end of the
            // connection.
            return;
        };
        if saving.machine.snapshot() != id {
            return;
        }
        let parts = saving.machine.parts();
        if let Err(error) = parts.unlock_disks() {
            // Some of the images may be unlocked.
            saving.owner = Owner::Unknown;
            self.snapshot_outcome = Some(Err(error.into()));
            self.go_on_here();
            return;
        }
        let guest = match saving.afterwards {
            Afterwards::Run => GuestState::Running,
            Afterwards::StayPaused => GuestState::Paused,
        };
        parts.hand_over(vm, guest);
        saving.owner = Owner::Destination;
    }

    /// Ends a migration after the handover.
    pub(super) fn end_handover(&mut self, description: Description, handover: Handover) {
        let Phase::Saving(saving) = &mut self.phase else {
            // The VM was killed during the handover.
            return;
        };
        if saving.machine.snapshot() != description.id {
            return;
        }
        match handover {
            Handover::Completed => {
                // The machine is dropped without a last write to its disks, which now belong to the
                // destination.
                let stop = Stop {
                    reason: StopReason::Migrated,
                    error: None,
                    exit_code: None,
                };
                self.phase = Phase::Stopped(stop, None);
                self.adopt_devices();
                self.snapshot_outcome = Some(Ok(Saved::Snapshot(description)));
            }
            Handover::Refused(refusal) => {
                saving.owner = Owner::Unknown;
                let error = MigrationError::Refused(refusal);
                self.snapshot_outcome = Some(Err(error.into()));
                self.go_on_here();
            }
            Handover::Unknown(source) => {
                saving.owner = Owner::Unknown;
                self.snapshot_outcome = Some(Err(SnapshotError::OutcomeUnknown { source }));
            }
        }
    }

    /// Continues a VM that the destination does not have. If another VM uses its disks already, it
    /// stays paused.
    fn go_on_here(&mut self) {
        let Phase::Saving(saving) = &self.phase else {
            return;
        };
        let afterwards = saving.afterwards;
        match self.take_back() {
            Ok(()) => self.go_on(afterwards),
            Err(error) => log::warn!("the VM stays paused after its migration: {error}"),
        }
    }

    /// Takes back a VM after a migration with an unknown result: locks the disk images, and then
    /// wakes the devices. Until then, the devices must not write to the images, not even the
    /// requests that the guest has already queued. Has no effect on other VMs.
    ///
    /// # Errors
    ///
    /// Fails without any change while another VM uses the images, such as the one on the
    /// destination.
    pub(super) fn take_back(&mut self) -> Result<(), MachineError> {
        if !self.has_unknown_owner() {
            return Ok(());
        }
        match self.take_phase() {
            Phase::Saving(saving) => {
                let locked = saving.machine.parts().lock_disks_again();
                self.phase = match locked {
                    Ok(()) => Phase::Paused(Box::new(saving.machine.wake())),
                    Err(_) => Phase::Saving(saving),
                };
                locked
            }
            phase => {
                self.phase = phase;
                Ok(())
            }
        }
    }

    /// Returns whether the result of a migration is unknown, so that the guest may run on the
    /// destination.
    pub(super) fn has_unknown_owner(&self) -> bool {
        matches!(&self.phase, Phase::Saving(saving) if saving.owner == Owner::Unknown)
    }

    /// Returns whether this VM was released to the destination of a migration, and has not been
    /// taken back. [`Self::cancel_snapshot`] then has no effect, and
    /// [`Self::take_snapshot_outcome`] returns the outcome of the handover.
    #[must_use]
    pub fn is_released(&self) -> bool {
        matches!(&self.phase, Phase::Saving(saving) if saving.owner != Owner::Here)
    }
}
