//! Migrations whose command has not recorded their outcome yet.
//!
//! A migrated VM must not start again on this host. Only the process of the VM and the command know
//! the outcome of a migration, so the VM could start twice if both were killed before the command
//! had recorded it. The command therefore creates a file before its request, holds its lock for its
//! lifetime, and removes the file after the record (decision 0279).

use std::fs::{File, TryLockError};
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use kiln_api::{StopReason, Vm, VmState};
use kiln_error_codes::ErrorCode;

use super::{VmDirectory, is_at, not_usable};
use crate::failure::Failure;
use crate::terminal_text::escape_line;

/// The name of the file. An earlier version of Kiln removes it like a temporary file.
pub(super) const UNFINISHED_MIGRATION: &str = "vm.json.migration";

/// The maximum size of a destination in a message.
const MAX_DESTINATION: u64 = 1000;

/// The lock of a file for a migration. The kernel releases it when the command ends.
#[derive(Debug)]
pub(crate) struct MigrationLock {
    /// The locked file.
    file: File,
    /// The destination of an earlier migration without a known outcome, or nothing.
    earlier: Vec<u8>,
}

impl Drop for MigrationLock {
    fn drop(&mut self) {
        // A child process that starts now would keep a lock that only ends with the open file. The
        // kernel does not refuse to release a lock.
        let _ = self.file.unlock();
    }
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
            let mut earlier = Vec::new();
            file.read_to_end(&mut earlier)?;
            replace_content(&file, destination.as_bytes())?;
            // Without this, the guest could run twice after a crash of the host.
            kiln_file_sync::sync_all(&file)?;
            let directory = path.parent().unwrap_or(Path::new("/"));
            kiln_file_sync::sync_all(&File::open(directory)?)?;
            Ok::<_, io::Error>(MigrationLock { file, earlier })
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
            // A shared lock, because several commands can read the file at the same time.
            let is_in_progress = match file.try_lock_shared() {
                Ok(()) => false,
                Err(TryLockError::WouldBlock) => true,
                Err(TryLockError::Error(error)) => return Err(failed(error)),
            };
            // The command has removed the file after the record of the outcome.
            if !is_in_progress && !is_at(&file, &path).map_err(failed)? {
                continue;
            }
            let mut content = Vec::new();
            let mut start = (&file).take(MAX_DESTINATION);
            start.read_to_end(&mut content).map_err(failed)?;
            // A child process that starts now would otherwise keep the lock.
            file.unlock().map_err(failed)?;
            let destination = String::from_utf8_lossy(&content).into_owned();
            return Ok(Some(UnfinishedMigration {
                path,
                destination,
                is_in_progress,
            }));
        }
        Ok(None)
    }

    /// Checks that a stopped VM has not migrated, as far as its record shows.
    pub(crate) fn check_not_migrated(&self, vm: &Vm) -> Result<(), Failure> {
        let name = self.name();
        let reason = vm.stop.as_ref().map(|stop| &stop.reason);
        if reason != Some(&StopReason::Migrated) {
            return Ok(());
        }
        Err(Failure {
            code: ErrorCode::StateNotAllowed,
            detail: format!("`{name}` has migrated, and its guest runs at the destination"),
            fix: Some(format!("remove the remainder with `kiln rm {name}`")),
        })
    }

    /// Checks that the guest of a stopped or paused VM does not run at the destination of a
    /// migration, as far as this host knows. A second copy of the guest would change the same
    /// disks, or continue with outdated ones. The command of an unfinished migration can still wait
    /// for the outcome after the end of the process.
    pub(crate) fn check_migration_finished(&self, vm: &Vm) -> Result<(), Failure> {
        self.check_not_migrated(vm)?;
        let unfinished = self.migration_without_outcome()?;
        unfinished.map_or(Ok(()), |migration| {
            Err(migration.failure(self.name(), vm.state))
        })
    }

    /// Records that a migration has failed, and that the guest has not moved. If the guest may have
    /// moved in an earlier migration, this stays recorded.
    pub(crate) fn revert_migration(&self, migration: &MigrationLock) -> Result<(), Failure> {
        let MigrationLock { file, earlier } = migration;
        if earlier.is_empty() {
            return self.end_migration();
        }
        replace_content(file, earlier).map_err(|error| not_usable(&self.path, &error))
    }

    /// Records the end of the migration. This follows the record of a successful one.
    pub(crate) fn end_migration(&self) -> Result<(), Failure> {
        self.remove_beside_record(UNFINISHED_MIGRATION)
    }
}

/// Replaces the content of a file, from its start.
fn replace_content(file: &File, content: &[u8]) -> io::Result<()> {
    file.set_len(0)?;
    file.write_all_at(content, 0)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use kiln_test_files::TestDirectory;

    use crate::runtime_directory::RuntimeDirectory;

    #[test]
    fn a_child_process_does_not_keep_the_lock() {
        let files = TestDirectory::new("migration");
        let directory = RuntimeDirectory::at(files.join("runtime")).vm("web");
        fs::create_dir_all(&directory.path).unwrap();
        let lock = directory.begin_migration("other").unwrap();
        // A new process has a copy of each open file until its program runs.
        let copy = lock.file.try_clone().unwrap();
        let is_in_progress = || {
            let migration = directory.migration_without_outcome().unwrap();
            migration.unwrap().is_in_progress
        };
        assert!(is_in_progress());
        drop(lock);
        assert!(!is_in_progress());
        drop(copy);
    }
}
