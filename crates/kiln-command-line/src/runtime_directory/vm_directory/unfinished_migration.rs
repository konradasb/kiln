//! Migrations whose command has not recorded their outcome yet.
//!
//! A migrated VM must not start again on this host. Only the process of the VM and the command know
//! the outcome of a migration, so the VM could start twice if both were killed before the command
//! had recorded it. The command therefore creates a file before its request, holds its lock for its
//! lifetime, and removes the file after the record (decision 0279).

use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use kiln_api::VmState;
use kiln_error_codes::ErrorCode;

use super::{VmDirectory, not_usable, remove_file_if_present};
use crate::failure::Failure;
use crate::terminal_text::escape_line;

/// The name of the file. An earlier version of Kiln removes it like a temporary file.
pub(super) const UNFINISHED_MIGRATION: &str = "vm.json.migration";

/// The maximum size of a destination in a message.
const MAX_DESTINATION: usize = 1000;

/// The lock of a file for a migration. The kernel releases it when the command ends.
#[derive(Debug)]
pub(crate) struct MigrationLock {
    /// The locked file.
    _file: File,
}

/// A migration without a recorded outcome.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct UnfinishedMigration {
    /// The file.
    path: PathBuf,
    /// The destination, as the user has written it.
    destination: String,
    /// Whether its command still exists, and will record the outcome.
    is_in_progress: bool,
}

impl UnfinishedMigration {
    /// Returns the failure for a VM in this state whose guest must not continue here, because it
    /// could be a second copy.
    pub(crate) fn failure(&self, name: &str, state: VmState) -> Failure {
        let destination = escape_line(&self.destination);
        if self.is_in_progress {
            return Failure {
                code: ErrorCode::StateNotAllowed,
                detail: format!(
                    "a migration of `{name}` to `{destination}` is in progress, and its guest may \
                     run there"
                ),
                fix: Some("wait until `kiln migrate` has ended".to_owned()),
            };
        }
        let next = if state == VmState::Paused {
            format!("resume it here with `kiln resume {name}`")
        } else {
            let path = self.path.display();
            format!("delete the file {path} and start the VM again")
        };
        Failure {
            code: ErrorCode::StateNotAllowed,
            detail: format!(
                "a migration of `{name}` to `{destination}` was interrupted, and its guest may run \
                 there"
            ),
            fix: Some(format!(
                "check the destination: if the guest runs there, remove the remainder with `kiln \
                 rm {name}`; otherwise, {next}"
            )),
        }
    }
}

impl VmDirectory {
    /// Records that a migration of this VM begins. This precedes the request.
    pub(crate) fn begin_migration(&self, destination: &str) -> Result<MigrationLock, Failure> {
        let [path, _] = self.paths_beside_record(UNFINISHED_MIGRATION);
        let begin = || {
            // The file of a killed command may exist. Its content is replaced under the lock.
            let mut options = File::options();
            let options = options.read(true).write(true).create(true).truncate(false);
            let mut file = options.open(&path)?;
            file.try_lock()?;
            file.set_len(0)?;
            file.write_all(destination.as_bytes())?;
            // Without this, the guest could run twice after a crash of the host.
            kiln_file_sync::sync_all(&file)?;
            let directory = path.parent().unwrap_or(Path::new("/"));
            kiln_file_sync::sync_all(&File::open(directory)?)?;
            Ok::<_, io::Error>(MigrationLock { _file: file })
        };
        begin().map_err(|error| not_usable(&path, &error))
    }

    /// Returns the migration of this VM whose command was killed, if there is one.
    pub(crate) fn unfinished_migration(&self) -> Result<Option<UnfinishedMigration>, Failure> {
        let migration = self.migration_without_outcome()?;
        Ok(migration.filter(|migration| !migration.is_in_progress))
    }

    /// Returns the migration of this VM whose outcome is not recorded, if there is one.
    pub(crate) fn migration_without_outcome(&self) -> Result<Option<UnfinishedMigration>, Failure> {
        for path in self.paths_beside_record(UNFINISHED_MIGRATION) {
            let failed = |error| not_usable(&path, &error);
            let file = match File::open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(failed(error)),
            };
            let is_in_progress = match file.try_lock() {
                Ok(()) => false,
                Err(TryLockError::WouldBlock) => true,
                Err(TryLockError::Error(error)) => return Err(failed(error)),
            };
            let content = fs::read(&path).map_err(failed)?;
            let content = content.get(..MAX_DESTINATION).unwrap_or(&content);
            let destination = String::from_utf8_lossy(content).into_owned();
            return Ok(Some(UnfinishedMigration {
                path,
                destination,
                is_in_progress,
            }));
        }
        Ok(None)
    }

    /// Records the end of the migration. This follows the record of a successful one.
    pub(crate) fn end_migration(&self) -> Result<(), Failure> {
        let mut paths = self.paths_beside_record(UNFINISHED_MIGRATION).into_iter();
        paths.try_for_each(|path| remove_file_if_present(&path))
    }
}
