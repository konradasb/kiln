//! The record of a migration in the files of the source.

use kiln_api::{Stop, StopReason, Vm, VmState};
use kiln_error_codes::ErrorCode;

use super::kill_points::{KillPoint, reach};
use super::{BackgroundVm, PATIENCE};
use crate::failure::Failure;
use crate::runtime_directory::MigrationLock;

/// The codes of a failed migration after which the guest may run at the destination.
const UNKNOWN_OUTCOMES: [ErrorCode; 3] = [
    ErrorCode::MigrationOutcomeUnknown,
    ErrorCode::ProcessNotAnswering,
    ErrorCode::ProcessGone,
];

impl BackgroundVm {
    /// Migrates the VM with `migrate`, and records the outcome, so that the guest does not start
    /// again after the end of its process. A kill of this command at any time does not permit a
    /// start without a decision of the user.
    pub(crate) fn migrate_with(
        &self,
        destination: &str,
        migrate: impl FnOnce() -> Result<Vm, Failure>,
    ) -> Result<Vm, Failure> {
        // The migration is also possible from a host whose disk is full.
        let begun = self.begin_migration(destination);
        let begun = begun.inspect_err(|failure| {
            log::warn!(
                "cannot record the begin of the migration: {}",
                failure.detail
            );
        });
        reach(KillPoint::MigrationBegun);
        let migrated = migrate();
        reach(KillPoint::Migrated);
        let recorded = match &migrated {
            Ok(_) => self.record_migration(),
            Err(failure) if UNKNOWN_OUTCOMES.contains(&failure.code) => Ok(()),
            // Without the lock, the file is that of another command.
            Err(_) if begun.is_ok() => self.directory.end_migration(),
            Err(_) => Ok(()),
        };
        if let Err(failure) = recorded {
            log::warn!("cannot record the migration: {}", failure.detail);
        }
        drop(begun);
        migrated
    }

    /// Records that a migration begins.
    fn begin_migration(&self, destination: &str) -> Result<MigrationLock, Failure> {
        let _change = self.begin_change()?;
        self.directory.begin_migration(destination)
    }

    /// Records that the VM has migrated.
    pub(crate) fn record_migration(&self) -> Result<(), Failure> {
        let _change = self.begin_change()?;
        self.write_migration()
    }

    /// Writes that the VM has migrated. The caller holds the lock for changes.
    fn write_migration(&self) -> Result<(), Failure> {
        let mut recorded = self.directory.read_vm()?;
        recorded.stop = Some(Stop {
            reason: StopReason::Migrated,
            problem: None,
            exit_code: None,
        });
        self.directory.write_vm(&recorded)?;
        self.directory.end_migration()
    }

    /// Records the outcome of a migration whose command was killed, if the process of the VM knows
    /// it. The caller holds the lock for changes.
    ///
    /// A guest that is paused may run at the destination, for example because the connection ended
    /// during the handover. Once the user has resumed it, it certainly belongs to this host.
    pub(super) fn complete_interrupted_migration(&self) -> Result<(), Failure> {
        if self.directory.unfinished_migration()?.is_none() {
            return Ok(());
        }
        // Without a response, the outcome stays unknown, and only a start of the VM is refused.
        let Ok(vm) = self.client.vm(PATIENCE) else {
            return Ok(());
        };
        let reason = vm.stop.map(|stop| stop.reason);
        match (vm.state, reason) {
            (_, Some(StopReason::Migrated)) => self.write_migration(),
            (VmState::Running | VmState::Stopped, _) => self.directory.end_migration(),
            (VmState::Created | VmState::Paused, _) => Ok(()),
        }
    }

    /// Resumes the guest. It certainly belongs to this host afterwards, also after an interrupted
    /// migration.
    pub(crate) fn resume(&self) -> Result<(), Failure> {
        self.client.resume()?;
        if self.directory.unfinished_migration()?.is_some()
            && let Err(failure) = self.begin_change()
        {
            log::warn!("cannot record the end of the migration: {}", failure.detail);
        }
        Ok(())
    }

    /// Checks that no migration without a known outcome may have moved the guest of a VM that is
    /// stopped or paused. Its command can still wait for the outcome after the end of the process.
    pub(crate) fn check_migration_finished(&self, state: VmState) -> Result<(), Failure> {
        let unfinished = self.directory.migration_without_outcome()?;
        unfinished.map_or(Ok(()), |migration| {
            Err(migration.failure(self.directory.name(), state))
        })
    }
}
