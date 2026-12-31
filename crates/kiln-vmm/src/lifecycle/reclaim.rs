//! Immediate reclaim of the guest's free memory.

use std::time::Duration;

use kiln_units::ByteSize;

use super::rest::{Released, Restless};
use super::{GuestResourceError, Phase, StopReason, Vm};
use crate::machine::{HintedMemory, Parts};

/// The time limit for the guest to report its free memory. Other requests for the VM wait in the
/// meantime. After the limit, only the memory reported so far is reclaimed.
const TIMEOUT: Duration = Duration::from_secs(1);

impl Vm {
    /// Discards the free memory of the guest, so that the host can use it and the next snapshot
    /// does not contain it. The guest receives new pages on the next access. Returns the size of
    /// the memory that the host regains. This excludes free memory that the guest has never used.
    ///
    /// The guest is paused briefly. The VM requires a balloon, and the guest a driver with free
    /// page hinting. Without such a driver, no memory is discarded.
    ///
    /// # Errors
    ///
    /// Fails if the guest is not running, if the VM has no balloon, if the back end of a vhost-user
    /// device cannot log its memory writes, or if a device does not complete its requests in time.
    /// The VM continues in these cases. If the machine itself fails, the VM has stopped.
    pub fn reclaim_free_memory(&mut self) -> Result<ByteSize, GuestResourceError> {
        let state = self.state();
        let Phase::Running(machine) = &self.phase else {
            return Err(GuestResourceError::NotRunning { state });
        };
        if machine.parts().memory_devices().balloon().is_none() {
            return Err(GuestResourceError::NoBalloon);
        }
        if let Some(device) = machine.parts().io_devices().back_end_without_log() {
            let device = device.to_owned();
            return Err(GuestResourceError::WritesOfBackEnd { device });
        }
        if self.unfinished_snapshot.is_some() {
            return Err(GuestResourceError::SnapshotInProgress);
        }
        if self.debugger.is_some() {
            return Err(GuestResourceError::DebuggerAttached);
        }
        let result = self.hint().and_then(|hinted| self.discard(hinted));
        // The guest must regain its memory, even after an error.
        if let Some(parts) = self.parts() {
            Parts::end_hinting(parts);
        }
        result
    }

    /// Requests the free memory of the guest, while its writes are logged.
    fn hint(&mut self) -> Result<HintedMemory, GuestResourceError> {
        let is_logging = self.change_memory(Parts::start_write_log);
        is_logging.ok_or(GuestResourceError::MachineGone)??;
        let Phase::Running(machine) = &self.phase else {
            return Err(GuestResourceError::MachineGone);
        };
        Ok(machine.hint_free_memory(TIMEOUT)?)
    }

    /// Pauses the machine, and discards the reported memory.
    fn discard(&mut self, hinted: HintedMemory) -> Result<ByteSize, GuestResourceError> {
        let (mut machine, afterwards) =
            self.come_to_rest(Released::Removed)
                .map_err(|error| match error {
                    Restless::State(state) => GuestResourceError::NotRunning { state },
                    Restless::Unchanged(error) => GuestResourceError::Machine(error),
                    Restless::Saving => GuestResourceError::SnapshotInProgress,
                    Restless::Debugged => GuestResourceError::DebuggerAttached,
                    Restless::Ended => GuestResourceError::MachineGone,
                })?;
        let result = machine.discard(hinted);
        self.phase = Phase::Paused(Box::new(machine.wake()));
        self.go_on(afterwards);
        if self
            .stop_cause()
            .is_some_and(|stop| stop.reason == StopReason::Failed)
        {
            return Err(GuestResourceError::MachineGone);
        }
        Ok(result?)
    }
}

#[cfg(test)]
mod tests;
