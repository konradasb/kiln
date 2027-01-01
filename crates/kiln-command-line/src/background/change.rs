//! Changes of a background VM in several steps, such as a fork or the start in a new process.
//!
//! Two commands can change the same VM, and Ctrl-C can end a command at any time. Between two
//! steps, the state of the process and `vm.json` differ, so neither may happen there.

use super::BackgroundVm;
use crate::deferred_signals::DeferredSignals;
use crate::failure::Failure;
use crate::runtime_directory::ChangeLock;

/// The exclusive right of this command to change a VM. Until drop, a signal such as Ctrl-C does not
/// end this process.
#[derive(Debug)]
pub(super) struct Change {
    /// The lock. It is released first, because the end of the signals can end the process.
    _lock: ChangeLock,
    /// The signals.
    pub(super) signals: DeferredSignals,
}

impl BackgroundVm {
    /// Waits for the changes of other commands, completes that of a killed one, and begins another.
    /// The state of the VM must be read afterwards.
    pub(super) fn begin_change(&self) -> Result<Change, Failure> {
        let change = self.begin_change_if_present()?;
        let change = change.ok_or_else(|| self.removed_meanwhile())?;
        self.complete_interrupted_fork()?;
        self.complete_interrupted_merge()?;
        self.complete_interrupted_migration()?;
        Ok(change)
    }

    /// Begins a change, or returns `None` if another command has removed the VM.
    pub(super) fn begin_change_if_present(&self) -> Result<Option<Change>, Failure> {
        let signals = DeferredSignals::block()?;
        let lock = self.directory.lock_changes(&|| signals.are_absent())?;
        Ok(lock.map(|lock| Change {
            _lock: lock,
            signals,
        }))
    }
}
