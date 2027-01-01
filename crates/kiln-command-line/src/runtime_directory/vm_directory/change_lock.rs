//! The lock against simultaneous changes of a VM by several commands.
//!
//! The VM process holds the lock file for its lifetime, so that lock says nothing about commands. A
//! command that replaces the process, or that changes `vm.json` in several steps, therefore locks
//! the directory itself. Otherwise, two forks at the same time could record the same layers,
//! although the disks of the VM have those of both.
//!
//! The kernel releases the lock at the end of the command, so a killed command does not block the
//! next one.

use std::fs::{File, TryLockError};
use std::io::ErrorKind;
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_sdk::Error as ClientError;

use super::{INTERVAL, VmDirectory, is_at, not_usable};
use crate::failure::Failure;

/// The time limit for the change of another command. A fork is the longest one, because a restored
/// guest may have to load its memory first.
const PATIENCE: Duration = Duration::from_secs(60);

/// The exclusive right to change a VM, until drop.
#[derive(Debug)]
pub(crate) struct ChangeLock {
    /// The locked directory.
    directory: File,
}

impl Drop for ChangeLock {
    fn drop(&mut self) {
        // A child process has a copy of the open file until its program runs. The end of the last
        // copy would otherwise release the lock.
        if let Err(error) = self.directory.unlock() {
            log::debug!("cannot unlock the directory of a VM: {error}");
        }
    }
}

impl VmDirectory {
    /// Waits for the end of the changes by other commands, and excludes them until the lock is
    /// dropped. Returns `None` if the directory does not exist, or if a command has removed it
    /// during the wait. The wait also ends once `is_wanted` returns false.
    ///
    /// The caller must read the state of the VM again afterwards. It must not hold the lock
    /// already.
    pub(crate) fn lock_changes(
        &self,
        is_wanted: &dyn Fn() -> bool,
    ) -> Result<Option<ChangeLock>, Failure> {
        self.lock_changes_within(PATIENCE, is_wanted)
    }

    /// Acquires the lock like [`VmDirectory::lock_changes`], with this time limit.
    pub(in crate::runtime_directory) fn lock_changes_within(
        &self,
        patience: Duration,
        is_wanted: &dyn Fn() -> bool,
    ) -> Result<Option<ChangeLock>, Failure> {
        let failed = |error| not_usable(&self.path, &error);
        let directory = match File::open(&self.path) {
            Ok(directory) => directory,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(failed(error)),
        };
        let started = Instant::now();
        loop {
            match directory.try_lock() {
                Ok(()) => {
                    let is_current = is_at(&directory, &self.path).map_err(failed)?;
                    return Ok(is_current.then_some(ChangeLock { directory }));
                }
                Err(TryLockError::WouldBlock) if !is_wanted() => {
                    return Err(ClientError::Cancelled.into());
                }
                Err(TryLockError::WouldBlock) if started.elapsed() < patience => {
                    thread::sleep(INTERVAL);
                }
                Err(TryLockError::WouldBlock) => return Err(self.changes_too_long()),
                Err(TryLockError::Error(error)) => return Err(failed(error)),
            }
        }
    }

    /// Returns the failure for a VM that another command changes for too long.
    fn changes_too_long(&self) -> Failure {
        Failure {
            code: ErrorCode::StateNotAllowed,
            detail: format!("another command is changing the VM `{}`", self.name),
            fix: Some("repeat the command after the end of the other one".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use kiln_test_files::TestDirectory;

    use crate::runtime_directory::RuntimeDirectory;

    #[test]
    fn a_child_process_does_not_keep_the_lock() {
        let test = TestDirectory::new("change-lock");
        fs::create_dir(test.join("web")).unwrap();
        let directory = RuntimeDirectory::at(test.to_path_buf()).vm("web");
        let lock = directory.lock_changes(&|| true).unwrap().unwrap();
        // A new process has such a copy until its program runs.
        let copy = lock.directory.try_clone().unwrap();
        drop(lock);
        assert!(directory.lock_changes(&|| false).unwrap().is_some());
        drop(copy);
    }
}
