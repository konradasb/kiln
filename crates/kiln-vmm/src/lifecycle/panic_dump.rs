//! The reaction to a panic of the guest kernel: a crash dump, a stop of the VM, or both.
//!
//! The VM is paused from the report of the panic until the dump is complete. A kernel often resets
//! the machine directly after the report. This reset takes effect after the dump.

use std::mem;
use std::sync::Arc;

use kiln_debugger::Stop as DebuggerStop;
use kiln_snapshot::SnapshotId;
use kiln_spec::OnPanic;
use kiln_trace::Span;

use super::saving::{Afterwards, Owner, Saving};
use super::{Action, Phase, StopReason, Vm};
use crate::snapshot::{DumpTarget, Saved, SnapshotError, SnapshotTarget};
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
    /// The crash dump is being written.
    Dumping {
        /// The ID of the dump.
        dump: SnapshotId,
        /// The event with which the guest has stopped its machine after the panic, if any.
        ending: Ending,
    },
}

impl Vm {
    /// Records the panic of the guest kernel, and starts the reaction that the spec requires.
    pub(super) fn react_to_panic(&mut self) {
        self.is_panic_unreported = true;
        self.panic_count = self.panic_count.saturating_add(1);
        self.note_stop(DebuggerStop::Panic);
        let lifecycle = &self.spec.lifecycle;
        if lifecycle.on_panic == OnPanic::Continue && lifecycle.panic_dump.is_none() {
            return;
        }
        self.panic_reaction = PanicReaction::Due;
        if self.is_copying_disks() {
            self.postpone(MachineEvent::GuestPanicked);
        } else if !self.has_debugger() {
            // With a debugger, the guest must first get its original instructions back.
            self.dump_after_panic(None);
        }
    }

    /// Returns whether the VM must still react to a panic.
    pub(super) fn has_due_panic(&self) -> bool {
        matches!(self.panic_reaction, PanicReaction::Due)
    }

    /// Returns whether the VM is paused for the crash dump of a panic.
    pub(super) fn is_dumping_after_panic(&self) -> bool {
        matches!(self.panic_reaction, PanicReaction::Dumping { .. })
    }

    /// Starts the crash dump if the spec has a file for it, or else completes the reaction.
    /// `ending` is the event with which the guest has stopped its machine after the panic, if any.
    pub(super) fn dump_after_panic(&mut self, mut ending: Ending) {
        self.panic_reaction = PanicReaction::Complete;
        if self.spec.lifecycle.panic_dump.is_none() {
            self.end_panic_reaction(ending, Afterwards::StayPaused);
            return;
        }
        // The panic is more important than a snapshot whose memory is still being copied.
        let _ = self.interrupt_snapshot();
        let afterwards = match self.phase {
            Phase::Running(_) => Afterwards::Run,
            _ => Afterwards::StayPaused,
        };
        // On failure the VM has stopped, which the start of the dump detects.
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
        match self.begin_panic_dump(afterwards) {
            Ok(dump) => self.panic_reaction = PanicReaction::Dumping { dump, ending },
            Err(error) => {
                warn_of_failure(&error);
                self.end_panic_reaction(ending, afterwards);
            }
        }
    }

    /// Starts to write the crash dump of the paused VM, and returns its ID.
    fn begin_panic_dump(&mut self, afterwards: Afterwards) -> Result<SnapshotId, SnapshotError> {
        let file = match self.parts() {
            Some(parts) => parts.empty_panic_dump()?,
            None => {
                return Err(SnapshotError::NothingToSave {
                    state: self.state(),
                });
            }
        };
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
        let target = SnapshotTarget::Dump(DumpTarget::File(file));
        match machine.save(Arc::new(target), None, None) {
            Ok(machine) => {
                let dump = machine.snapshot();
                self.phase = Phase::Saving(Box::new(Saving {
                    machine,
                    afterwards,
                    owner: Owner::Here,
                    capture: Span::none(),
                }));
                Ok(dump)
            }
            Err((machine, error)) => {
                self.phase = Phase::Paused(machine);
                Err(error)
            }
        }
    }

    /// Completes the reaction to a panic if this snapshot is its crash dump. Otherwise returns the
    /// result of the snapshot.
    pub(super) fn end_panic_dump(
        &mut self,
        id: SnapshotId,
        result: Result<Saved, SnapshotError>,
    ) -> Option<Result<Saved, SnapshotError>> {
        let ending = match mem::take(&mut self.panic_reaction) {
            PanicReaction::Dumping { dump, ending } if dump == id => ending,
            reaction => {
                self.panic_reaction = reaction;
                return Some(result);
            }
        };
        if let Err(error) = result {
            warn_of_failure(&error);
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

/// Logs the reason why there is no crash dump.
fn warn_of_failure(error: &SnapshotError) {
    log::warn!("cannot write the crash dump of the panicked guest: {error}");
}
