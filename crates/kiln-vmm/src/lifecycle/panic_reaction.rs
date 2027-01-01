//! The reaction to a panic of the guest kernel: a crash dump or a snapshot, a stop of the VM, or
//! both.
//!
//! The VM is paused from the report of the panic until the dump or the snapshot is complete. A
//! kernel often resets the machine directly after the report. This reset takes effect afterwards.

use std::mem;

use kiln_debugger::Stop as DebuggerStop;
use kiln_snapshot::SnapshotId;
use kiln_spec::OnPanic;
use kiln_trace::Span;

use super::saving::{Afterwards, Purpose, Saving};
use super::{Action, Phase, StopReason, Vm};
use crate::machine::Parts;
use crate::snapshot::{Saved, SnapshotError};
use crate::{MachineError, MachineEvent, MachineEvents};

/// The event with which a guest has stopped its machine after a panic, if any.
pub(super) type Ending = Option<Box<MachineEvent>>;

/// The progress of the reaction to a panic.
#[derive(Debug, Default)]
pub(super) enum PanicReaction {
    /// The guest has not panicked since the boot, or the reaction is complete.
    #[default]
    Complete,
    /// The guest has panicked, and the reaction has not started.
    Due,
    /// The crash dump or the snapshot is being written.
    Saving {
        /// The ID of the dump or the snapshot.
        snapshot: SnapshotId,
        /// The event with which the guest has stopped its machine after the panic, if any.
        ending: Ending,
    },
}

/// The results of the crash dumps or snapshots at panics of the guest kernel.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PanicSaves {
    /// The number of complete dumps or snapshots.
    pub completed: u64,
    /// The number of dumps or snapshots that Kiln could not write.
    pub failed: u64,
    /// The number of dumps or snapshots that the end of the VM has interrupted.
    pub cancelled: u64,
}

impl PanicSaves {
    /// Counts a dump or a snapshot that has ended, and logs its error.
    fn record(&mut self, error: Option<&SnapshotError>) {
        let count = match error {
            None => &mut self.completed,
            Some(error) => {
                log::warn!("cannot save the panicked guest: {error}");
                &mut self.failed
            }
        };
        *count = count.saturating_add(1);
    }
}

impl Vm {
    /// Returns the results of the crash dumps or snapshots at panics of the guest kernel. A panic
    /// without files for it is not included.
    #[must_use]
    pub fn panic_saves(&self) -> PanicSaves {
        self.panic_saves
    }

    /// Counts the interruption of the crash dump or the snapshot, and completes the reaction.
    pub(super) fn cancel_panic_snapshot(&mut self) {
        self.panic_saves.cancelled = self.panic_saves.cancelled.saturating_add(1);
        self.panic_reaction = PanicReaction::Complete;
    }

    /// Records the panic of the guest kernel, and starts the reaction that the spec requires.
    pub(super) fn react_to_panic(&mut self) {
        self.is_panic_unreported = true;
        self.panic_count = self.panic_count.saturating_add(1);
        self.note_stop(DebuggerStop::Panic);
        if self.spec.lifecycle.on_panic == OnPanic::Continue && !self.has_panic_target() {
            return;
        }
        self.panic_reaction = PanicReaction::Due;
        if self.is_copying_disks() {
            self.postpone(MachineEvent::GuestPanicked);
        } else if !self.has_debugger() {
            // With a debugger, the guest must first get its original instructions back.
            self.save_after_panic(None);
        }
    }

    /// Returns whether the VM must still react to a panic.
    pub(super) fn has_due_panic(&self) -> bool {
        matches!(self.panic_reaction, PanicReaction::Due)
    }

    /// Returns whether a panic is saved in a crash dump or a snapshot.
    fn has_panic_target(&self) -> bool {
        self.parts().is_some_and(Parts::has_panic_target)
    }

    /// Returns whether the VM is paused for the crash dump or the snapshot of a panic.
    pub(super) fn is_saving_after_panic(&self) -> bool {
        matches!(self.panic_reaction, PanicReaction::Saving { .. })
    }

    /// Starts the crash dump or the snapshot if there are files for it, or else completes the
    /// reaction. `ending` is the event with which the guest has stopped its machine after the
    /// panic, if any.
    pub(super) fn save_after_panic(&mut self, mut ending: Ending) {
        self.panic_reaction = PanicReaction::Complete;
        if !self.has_panic_target() {
            self.end_panic_reaction(ending, Afterwards::StayPaused);
            return;
        }
        // The panic is more important than a snapshot whose memory is still being copied.
        let _ = self.interrupt_snapshot();
        let afterwards = match self.phase {
            Phase::Running(_) => Afterwards::Run,
            _ => Afterwards::StayPaused,
        };
        // On failure the VM has stopped, which the start of the snapshot detects.
        let _ = self.perform(Action::Pause);
        while let Some(event) = self.events().and_then(MachineEvents::take) {
            match event {
                MachineEvent::Reset
                | MachineEvent::PowerOff
                | MachineEvent::VcpuShutDown { .. } => {
                    ending.get_or_insert_with(|| Box::new(event));
                }
                event => self.take_event(event),
            }
        }
        match self.begin_panic_snapshot(afterwards) {
            Ok(snapshot) => self.panic_reaction = PanicReaction::Saving { snapshot, ending },
            Err(error) => {
                self.panic_saves.record(Some(&error));
                self.end_panic_reaction(ending, afterwards);
            }
        }
    }

    /// Starts to write the crash dump or the snapshot of the paused VM, and returns its ID.
    fn begin_panic_snapshot(
        &mut self,
        afterwards: Afterwards,
    ) -> Result<SnapshotId, SnapshotError> {
        let target = match self.parts() {
            Some(parts) => parts.empty_panic_target()?,
            None => {
                return Err(SnapshotError::NothingToSave {
                    state: self.state(),
                });
            }
        };
        if !target.is_dump() {
            // The VM may have other devices than at its creation.
            self.check_state_outside()?;
            target.check_temporary_disks(&self.spec.disks)?;
        }
        let machine = match self.take_phase() {
            Phase::Paused(machine) => machine,
            phase => {
                self.phase = phase;
                return Err(SnapshotError::NothingToSave {
                    state: self.state(),
                });
            }
        };
        let machine = match machine.rest() {
            Ok(machine) => machine,
            Err((machine, error)) => {
                self.phase = Phase::Paused(machine);
                return Err(error.into());
            }
        };
        match machine.save(target, None, None) {
            Ok(machine) => {
                let snapshot = machine.snapshot();
                self.phase = Phase::Saving(Box::new(Saving {
                    machine,
                    afterwards,
                    purpose: Purpose::Snapshot,
                    capture: Span::none(),
                }));
                Ok(snapshot)
            }
            Err((machine, error)) => {
                self.phase = Phase::Paused(machine);
                Err(error)
            }
        }
    }

    /// Completes the reaction to a panic if this is its crash dump or its snapshot. Otherwise
    /// returns the result.
    pub(super) fn end_panic_snapshot(
        &mut self,
        id: SnapshotId,
        result: Result<Saved, SnapshotError>,
    ) -> Option<Result<Saved, SnapshotError>> {
        let ending = match mem::take(&mut self.panic_reaction) {
            PanicReaction::Saving { snapshot, ending } if snapshot == id => ending,
            reaction => {
                self.panic_reaction = reaction;
                return Some(result);
            }
        };
        self.panic_saves.record(result.as_ref().err());
        if result.is_ok()
            && let Some(parts) = self.parts_mut()
        {
            parts.close_panic_snapshot();
        }
        let afterwards = match self.take_phase() {
            Phase::Saving(saving) => {
                self.phase = Phase::Paused(Box::new(saving.machine.wake()));
                saving.afterwards
            }
            phase => {
                self.phase = phase;
                Afterwards::StayPaused
            }
        };
        self.end_panic_reaction(ending, afterwards);
        None
    }

    /// Stops the VM if the spec requires it. Otherwise the guest continues, or its reset or
    /// power-off takes effect.
    ///
    /// If a debugger is attached, this waits until it continues or detaches.
    pub(super) fn end_panic_reaction(&mut self, ending: Ending, afterwards: Afterwards) {
        let Some(ending) = self.leave_to_debugger(ending) else {
            return;
        };
        if self.spec.lifecycle.on_panic == OnPanic::Stop {
            if self.stop_cause().is_none() {
                self.end(StopReason::Crashed, Some(MachineError::GuestPanicked));
            }
            return;
        }
        if let Some(event) = ending {
            self.take_event(*event);
        }
        if matches!(self.phase, Phase::Paused(_)) {
            self.go_on(afterwards);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_result_is_counted() {
        let mut saves = PanicSaves::default();
        saves.record(None);
        saves.record(Some(&SnapshotError::Interrupted));
        saves.record(Some(&SnapshotError::Interrupted));
        let expected = PanicSaves {
            completed: 1,
            failed: 2,
            cancelled: 0,
        };
        assert_eq!(saves, expected);
    }
}
