//! The handover of a VM to the destination of its migration.
//!
//! The first part of a migration is that of a snapshot, see [`saving`](super::saving). When the
//! destination has all contents, this thread decides whether the VM is released. From then on, only
//! the destination may run the guest, and a cancellation has no effect.

use std::io::{self, ErrorKind};
use std::time::{Duration, Instant};

use kiln_migration::{GuestState, Handover, MigrationError};
use kiln_snapshot::Description;

use super::saving::{Afterwards, Owner, Purpose};
use super::{Phase, Stop, StopReason, Vm};
use crate::MachineError;
use crate::migration::UnreleasedVm;
use crate::snapshot::{Saved, SnapshotError};

/// The time limit for the end of a handover when the VM is to end. It is longer than the time that
/// the connection waits for a reply, but a slow sender could prolong that one.
const HANDOVER_TIMEOUT: Duration = Duration::from_secs(12);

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
        if self.is_owned_by(&[Owner::Here, Owner::Destination]) {
            return Err(SnapshotError::SettingsSent);
        }
        Ok(())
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
            self.go_on_here(error.into());
            return;
        }
        let guest = match saving.afterwards {
            Afterwards::Run => GuestState::Running,
            Afterwards::StayPaused => GuestState::Paused,
        };
        parts.hand_over(vm, guest);
        saving.purpose = Purpose::Migration(Owner::Destination);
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
            Handover::Refused(refusal) => self.go_on_here(MigrationError::Refused(refusal).into()),
            Handover::NotReleased(error) => self.go_on_here(error.into()),
            Handover::Unknown(source) => {
                saving.purpose = Purpose::Migration(Owner::Unknown);
                self.snapshot_outcome = Some(Err(SnapshotError::OutcomeUnknown { source }));
            }
        }
    }

    /// Waits for the end of a handover in progress, before the VM ends. The reply of the
    /// destination decides whether the guest continues there, so without it, the VM could be
    /// started twice.
    ///
    /// Returns whether the VM has stopped because of its migration. If not, its guest is paused.
    pub(super) fn has_moved_at_last(&mut self) -> bool {
        if !self.is_handed_over() {
            return false;
        }
        let started = Instant::now();
        while let Phase::Saving(saving) = &mut self.phase
            && saving.purpose == Purpose::Migration(Owner::Destination)
        {
            saving.afterwards = Afterwards::StayPaused;
            let left = HANDOVER_TIMEOUT.saturating_sub(started.elapsed());
            if let Some(event) = saving.machine.parts().events().wait(left) {
                self.take_event(event);
            } else {
                saving.purpose = Purpose::Migration(Owner::Unknown);
                let source = io::Error::from(ErrorKind::TimedOut).into();
                self.snapshot_outcome = Some(Err(SnapshotError::OutcomeUnknown { source }));
            }
        }
        matches!(self.phase, Phase::Stopped(..))
    }

    /// Returns whether the VM is released, and the destination has not replied yet.
    fn is_handed_over(&self) -> bool {
        self.is_owned_by(&[Owner::Destination])
    }

    /// Continues a VM that the destination does not have, and ends the migration with this error.
    /// If another VM uses its disks already, the VM stays paused, and the error says so.
    fn go_on_here(&mut self, error: SnapshotError) {
        let Phase::Saving(saving) = &mut self.phase else {
            return;
        };
        let afterwards = saving.afterwards;
        // Some of the disk images may be unlocked.
        saving.purpose = Purpose::Migration(Owner::Unknown);
        let outcome = match self.take_back() {
            Ok(()) => {
                self.go_on(afterwards);
                error
            }
            Err(source) => SnapshotError::NotTakenBack {
                failure: Box::new(error),
                source: Box::new(source),
            },
        };
        self.snapshot_outcome = Some(Err(outcome));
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
        self.is_owned_by(&[Owner::Unknown])
    }

    /// Returns whether this VM was released to the destination of a migration, and has not been
    /// taken back. [`Self::cancel_snapshot`] then has no effect, and
    /// [`Self::take_snapshot_outcome`] returns the outcome of the handover.
    #[must_use]
    pub fn is_released(&self) -> bool {
        self.is_owned_by(&[Owner::Destination, Owner::Unknown])
    }

    /// Returns whether the VM is paused for a migration, during which one of these processes may
    /// run the guest.
    fn is_owned_by(&self, owners: &[Owner]) -> bool {
        match &self.phase {
            Phase::Saving(saving) => match saving.purpose {
                Purpose::Migration(owner) => owners.contains(&owner),
                Purpose::Snapshot => false,
            },
            _ => false,
        }
    }
}
