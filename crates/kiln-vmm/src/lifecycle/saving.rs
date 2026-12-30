//! Snapshots of a VM. Most of the memory is copied while the VM is running. The VM is paused only
//! for the rest, and resumes while the disks are copied and the files are made durable.

use std::sync::Arc;

use kiln_snapshot::SnapshotId;
use kiln_trace::{Span, enter};

use super::panic_reaction::PanicReaction;
use super::{Action, ActionError, Phase, StopReason, Vm, VmState};
use crate::machine::{BackgroundSnapshot, LayerMerge, LiveCopy, LiveCopyStep, SavingMachine};
use crate::snapshot::{Saved, SnapshotError, SnapshotProgress, SnapshotTarget};
use crate::{MachineError, MachineEvent, RestingMachine};

/// A VM that is paused for a snapshot.
#[derive(Debug)]
pub(super) struct Saving {
    /// The machine.
    pub(super) machine: SavingMachine,
    /// The state of the VM after the pause.
    pub(super) afterwards: Afterwards,
    /// The purpose of the saved state.
    pub(super) purpose: Purpose,
    /// The process that may run the guest.
    pub(super) owner: Owner,
    /// The span of the pause, which ends when the guest may run.
    pub(super) capture: Span,
}

/// The purpose of the state that a VM is paused for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Purpose {
    /// A snapshot or a crash dump. The guest continues in this VM.
    Snapshot,
    /// A migration. The guest continues with this state on the destination, unless the migration
    /// fails.
    Migration,
}

/// The process that may run the guest of a paused VM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Owner {
    /// This process.
    Here,
    /// The destination of a migration.
    Destination,
    /// This process or the destination of a migration, because the result of the handover is
    /// unknown. The machine stays at rest until [`Vm::take_back`] has locked its disk images.
    Unknown,
}

/// A snapshot in progress during which the guest can run.
#[derive(Debug)]
pub(super) enum UnfinishedSnapshot {
    /// The memory is being copied. The VM has not been paused yet.
    Memory(LiveCopy),
    /// The memory has been copied, and the disks are being copied.
    Disks {
        /// The snapshot.
        snapshot: BackgroundSnapshot,
        /// The event with which the guest has stopped its machine since then, if any.
        postponed: Option<Box<Postponed>>,
    },
    /// The layers of a disk are being merged into a file of the client. A snapshot or a fork would
    /// have to wait for the same thread.
    Layers(LayerMerge),
}

/// A stop of the machine that is delayed until the end of the snapshot. Without this delay, a
/// power-off of the guest would make the snapshot fail.
#[derive(Debug)]
pub(super) struct Postponed {
    /// The event.
    event: MachineEvent,
    /// The state of the VM after the event, if the guest has only rebooted.
    afterwards: Afterwards,
}

/// The state of a VM after the pause for a snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Afterwards {
    /// The VM resumes.
    Run,
    /// The VM stays paused, because it was paused before, or because a client has requested a
    /// pause.
    StayPaused,
}

/// What happens to the devices that the guest has released before a pause.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Released {
    /// They are removed.
    Removed,
    /// They stay until the end of the snapshot.
    Kept,
}

/// The reason why a machine cannot be brought to rest.
pub(super) enum Restless {
    /// The VM is neither running nor paused.
    State(VmState),
    /// A snapshot of the VM is in progress.
    Saving,
    /// A debugger is attached to the VM.
    Debugged,
    /// The machine is unchanged, because a device has not come to rest, or because the VM may run
    /// on the destination of its migration.
    Unchanged(MachineError),
    /// The machine has failed, and the VM has stopped.
    Ended,
}

impl UnfinishedSnapshot {
    /// Returns the ID of the snapshot.
    fn id(&self) -> SnapshotId {
        match self {
            Self::Memory(live_copy) => live_copy.id(),
            Self::Disks { snapshot, .. } => snapshot.id(),
            Self::Layers(merge) => merge.id(),
        }
    }
}

impl Vm {
    /// Starts a snapshot or a crash dump. [`Self::take_snapshot_outcome`] returns its result.
    ///
    /// If the VM is running, most of its memory is copied during its execution. The VM is then
    /// paused for the rest, and resumes. The snapshot contains the state at this pause. For a
    /// stream, the VM is paused immediately, until the end of the stream.
    ///
    /// # Errors
    ///
    /// Fails if the VM is neither running nor paused, if the files of the target are not empty or
    /// do not match the disks, if the back end of a vhost-user device has state of its own that it
    /// cannot save, if the VM has a PCI device of the host, or if the result of the previous
    /// snapshot has not been read. This method or the result is an error if a device does not
    /// complete its requests in time; the VM continues in this case. If the machine itself fails,
    /// the VM has stopped.
    pub fn save(&mut self, target: impl Into<SnapshotTarget>) -> Result<(), SnapshotError> {
        let target = target.into();
        target.check()?;
        target.check_disks(&self.spec.disks)?;
        if !target.is_dump() {
            self.check_state_outside()?;
        }
        if self.has_debugger() {
            return Err(SnapshotError::DebuggerAttached);
        }
        if self.snapshot_outcome.is_some() {
            // The client of the previous snapshot must not receive the result of this one.
            return Err(SnapshotError::InProgress);
        }
        // The copy of the memory and the pause hold the plugged memory themselves.
        let _held_until_then = match (&target, self.parts()) {
            (SnapshotTarget::Migration(migration), Some(parts)) => parts.describe_for(migration)?,
            _ => None,
        };
        let target = Arc::new(target);
        if self.unfinished_snapshot.is_none()
            && let Phase::Running(machine) = &mut self.phase
            && let Some(live_copy) = machine.begin_live_copy(&target)?
        {
            self.unfinished_snapshot = Some(UnfinishedSnapshot::Memory(live_copy));
        } else {
            self.halt_and_save(target, None)?;
        }
        // After an error, another snapshot can be in progress, which has its own trace.
        self.snapshot_trace = kiln_trace::current();
        Ok(())
    }

    /// Checks that no device has state outside this process that a snapshot cannot contain.
    pub(super) fn check_state_outside(&self) -> Result<(), SnapshotError> {
        if let Some(device) = self.spec.host_devices.first() {
            let device = device.id.clone().unwrap_or_default();
            return Err(SnapshotError::StateInHostDevice { device });
        }
        if let Some(parts) = self.parts()
            && let Some(device) = parts.io_devices().device_without_saved_state(&self.spec)
        {
            let device = device.id.clone().unwrap_or_default();
            return Err(SnapshotError::StateInBackEnd { device });
        }
        Ok(())
    }

    /// Continues a snapshot after a copy pass over the memory.
    pub(super) fn go_on_with_live_copy(
        &mut self,
        id: SnapshotId,
        result: Result<u64, SnapshotError>,
    ) {
        let live_copy = match self.unfinished_snapshot.take() {
            Some(UnfinishedSnapshot::Memory(live_copy)) if live_copy.id() == id => live_copy,
            // The snapshot was cancelled.
            unfinished => {
                self.unfinished_snapshot = unfinished;
                return;
            }
        };
        let target = Arc::clone(live_copy.target());
        if let Err(error) = self.try_live_copy(live_copy, result) {
            // The loader thread no longer writes to this target, and has cleared the files only
            // after its own errors.
            target.clear_after_error();
            self.snapshot_outcome = Some(Err(error));
        }
    }

    /// Starts another copy pass, or pauses the VM for the rest of the memory.
    fn try_live_copy(
        &mut self,
        mut live_copy: LiveCopy,
        result: Result<u64, SnapshotError>,
    ) -> Result<(), SnapshotError> {
        let Some(parts) = self.parts_mut() else {
            return Err(SnapshotError::Interrupted);
        };
        let step = result.and_then(|copied| live_copy.go_on(parts, copied));
        match step {
            Ok(LiveCopyStep::Pass) => {
                self.unfinished_snapshot = Some(UnfinishedSnapshot::Memory(live_copy));
                Ok(())
            }
            Ok(LiveCopyStep::Rest) => {
                let target = Arc::clone(live_copy.target());
                let saved = self.halt_and_save(target, Some(live_copy));
                if saved.is_err()
                    && let Some(parts) = self.parts()
                {
                    parts.end_write_log();
                }
                saved
            }
            Err(error) => {
                live_copy.cancel(parts);
                Err(error)
            }
        }
    }

    /// Pauses the VM, and starts writing the snapshot. `live_copy` is the part of the memory that
    /// has already been copied.
    fn halt_and_save(
        &mut self,
        target: Arc<SnapshotTarget>,
        live_copy: Option<LiveCopy>,
    ) -> Result<(), SnapshotError> {
        let capture = Span::child("snapshot.capture");
        let rest = {
            let _entered = capture.enter();
            // The passes of a live copy have used the devices, and a destination knows them.
            let released = match live_copy {
                Some(_) => Released::Kept,
                None => Released::Removed,
            };
            self.come_to_rest(released)
        };
        let (machine, afterwards) = rest.map_err(|error| match error {
            Restless::State(state) => SnapshotError::NothingToSave { state },
            Restless::Saving => SnapshotError::InProgress,
            Restless::Debugged => SnapshotError::DebuggerAttached,
            Restless::Unchanged(error) => SnapshotError::Machine(error),
            Restless::Ended => SnapshotError::Interrupted,
        })?;
        let purpose = match *target {
            SnapshotTarget::Migration(_) => Purpose::Migration,
            _ => Purpose::Snapshot,
        };
        let is_migration = purpose == Purpose::Migration;
        let time_to_deadline = self.time_to_deadline().filter(|_| is_migration);
        match machine.save(target, live_copy, time_to_deadline) {
            Ok(machine) => {
                self.phase = Phase::Saving(Box::new(Saving {
                    machine,
                    afterwards,
                    purpose,
                    owner: Owner::Here,
                    capture,
                }));
                Ok(())
            }
            Err((machine, error)) => {
                self.phase = Phase::Paused(machine);
                self.go_on(afterwards);
                Err(error)
            }
        }
    }

    /// Returns the result of the last snapshot or crash dump once: its description or its error.
    /// Returns `None` while the snapshot is in progress.
    pub fn take_snapshot_outcome(&mut self) -> Option<Result<Saved, SnapshotError>> {
        self.snapshot_outcome.take()
    }

    /// Cancels the snapshot in progress, if any. The VM resumes immediately, and the contents of
    /// the files are undefined. Has no effect if a migration has already released the VM to its
    /// destination.
    pub fn cancel_snapshot(&mut self) {
        if self.is_released() {
            return;
        }
        if self.is_saving_after_panic() {
            // The panic has already interrupted the snapshot of the client.
            self.snapshot_outcome = None;
            return;
        }
        let _entered = enter(self.snapshot_trace);
        let postponed = self.postponed().and_then(Option::take);
        let afterwards = self.interrupt_snapshot();
        self.snapshot_outcome = None;
        if let Some(afterwards) = afterwards {
            self.go_on(afterwards);
        }
        self.catch_up(postponed);
    }

    /// Cancels the snapshot in progress, but keeps a VM paused that is paused for the snapshot.
    /// Returns the intended state of this VM after the snapshot.
    pub(super) fn interrupt_snapshot(&mut self) -> Option<Afterwards> {
        if let Some(unfinished) = self.unfinished_snapshot.take() {
            self.snapshot_outcome = Some(Err(match &unfinished {
                UnfinishedSnapshot::Layers(_) => SnapshotError::MergeInterrupted,
                _ => SnapshotError::Interrupted,
            }));
            match (unfinished, self.parts_mut()) {
                (UnfinishedSnapshot::Layers(merge), _) => merge.cancel(),
                (UnfinishedSnapshot::Memory(live_copy), Some(parts)) => live_copy.cancel(parts),
                (UnfinishedSnapshot::Disks { snapshot, .. }, Some(parts)) => {
                    snapshot.cancel();
                    parts.forget_snapshot(snapshot);
                }
                // Without a machine, there is no snapshot in progress.
                (_, None) => {}
            }
            return None;
        }
        match self.take_phase() {
            Phase::Saving(saving) => {
                self.phase = Phase::Paused(Box::new(saving.machine.wake()));
                if self.is_saving_after_panic() {
                    // No client expects a result.
                    self.panic_reaction = PanicReaction::Complete;
                } else {
                    self.snapshot_outcome = Some(Err(SnapshotError::Interrupted));
                }
                Some(saving.afterwards)
            }
            phase => {
                self.phase = phase;
                None
            }
        }
    }

    /// Returns the progress of the snapshot, if there is an update since the last call. A fast
    /// snapshot has no updates.
    pub fn take_snapshot_progress(&mut self) -> Option<SnapshotProgress> {
        self.snapshot_progress.take()
    }

    /// Records the progress of a snapshot, unless the snapshot was cancelled.
    pub(super) fn note_progress(&mut self, progress: SnapshotProgress) {
        let unfinished = self.unfinished_snapshot.as_ref();
        let is_unfinished = unfinished.is_some_and(|unfinished| unfinished.id() == progress.id);
        let is_paused_for = self.halts_for(progress.id) && !self.is_saving_after_panic();
        if is_unfinished || is_paused_for {
            self.snapshot_progress = Some(progress);
        }
    }

    /// Resumes the VM, because the snapshot is complete except for the disks.
    pub(super) fn go_on_during_copy(&mut self, id: SnapshotId) {
        // A panicked guest is paused until its dump or snapshot is complete.
        if !self.halts_for(id) || self.is_saving_after_panic() {
            return;
        }
        match self.take_phase() {
            Phase::Saving(saving) => {
                let (machine, snapshot) = saving.machine.wake_during_copy();
                self.phase = Phase::Paused(Box::new(machine));
                self.unfinished_snapshot = Some(UnfinishedSnapshot::Disks {
                    snapshot,
                    postponed: None,
                });
                {
                    let _entered = saving.capture.enter();
                    self.go_on(saving.afterwards);
                }
                drop(saving.capture);
                if let Some(parts) = self.parts() {
                    parts.end_write_log();
                }
            }
            phase => self.phase = phase,
        }
    }

    /// Delays the stop of a machine until the end of the snapshot, and pauses the VM in the
    /// meantime.
    pub(super) fn postpone(&mut self, event: MachineEvent) {
        let afterwards = if matches!(self.phase, Phase::Running(_)) {
            if self.act(Action::Pause).is_err() {
                // The VM has stopped, and the snapshot has failed.
                return;
            }
            Afterwards::Run
        } else {
            // The guest caused the event immediately before a pause.
            Afterwards::StayPaused
        };
        if let Some(postponed) = self.postponed() {
            // A guest may cause several events. Only the first one counts, but the reaction to a
            // panic also needs the event with which the kernel stops the machine afterwards.
            match postponed {
                None => *postponed = Some(Box::new(Postponed { event, afterwards })),
                Some(first) if matches!(first.event, MachineEvent::GuestPanicked) => {
                    first.event = event;
                }
                Some(_) => {}
            }
        }
    }

    /// Processes a delayed event.
    fn catch_up(&mut self, postponed: Option<Box<Postponed>>) {
        if let Some(postponed) = postponed {
            let Postponed { event, afterwards } = *postponed;
            match event {
                MachineEvent::GuestPanicked => self.save_after_panic(None),
                event => self.take_event(event),
            }
            if let Phase::Saving(saving) = &mut self.phase {
                // The guest has panicked, and continues after the crash dump or the snapshot.
                saving.afterwards = afterwards;
            }
            // The guest has rebooted, unless the VM has stopped.
            if matches!(self.phase, Phase::Paused(_)) {
                self.go_on(afterwards);
            }
        }
    }

    /// Returns whether a snapshot of the VM is in progress.
    pub(super) fn is_being_saved(&self) -> bool {
        matches!(self.phase, Phase::Saving(_)) || self.unfinished_snapshot.is_some()
    }

    /// Returns whether the VM must stay paused for its snapshot.
    pub(super) fn must_stand_still(&self) -> bool {
        let has_ended = matches!(
            self.unfinished_snapshot,
            Some(UnfinishedSnapshot::Disks {
                postponed: Some(_),
                ..
            })
        );
        has_ended || matches!(self.phase, Phase::Saving(_))
    }

    /// Returns whether a snapshot contains all of the memory, but not yet all of the disks.
    pub(super) fn is_copying_disks(&self) -> bool {
        matches!(
            self.unfinished_snapshot,
            Some(UnfinishedSnapshot::Disks { .. })
        )
    }

    /// Returns the place for a delayed event, while the disks are being copied.
    fn postponed(&mut self) -> Option<&mut Option<Box<Postponed>>> {
        match &mut self.unfinished_snapshot {
            Some(UnfinishedSnapshot::Disks { postponed, .. }) => Some(postponed),
            Some(UnfinishedSnapshot::Memory(_) | UnfinishedSnapshot::Layers(_)) | None => None,
        }
    }

    /// Returns whether the VM is paused for this snapshot.
    fn halts_for(&self, id: SnapshotId) -> bool {
        matches!(&self.phase, Phase::Saving(saving) if saving.machine.snapshot() == id)
    }

    /// Records the result of a snapshot, and resumes the VM if it is still paused.
    pub(super) fn end_snapshot(&mut self, id: SnapshotId, result: Result<Saved, SnapshotError>) {
        let Some(result) = self.end_panic_snapshot(id, result) else {
            return;
        };
        if self.halts_for(id) {
            // The snapshot failed before the memory was complete.
            let afterwards = self.interrupt_snapshot();
            self.snapshot_outcome = Some(result);
            self.go_on(afterwards.unwrap_or(Afterwards::StayPaused));
            return;
        }
        match self.unfinished_snapshot.take() {
            Some(UnfinishedSnapshot::Disks {
                snapshot,
                postponed,
            }) if snapshot.id() == id => {
                if result.is_err()
                    && let Some(parts) = self.parts_mut()
                {
                    parts.forget_snapshot(snapshot);
                }
                self.snapshot_outcome = Some(result);
                self.catch_up(postponed);
            }
            Some(UnfinishedSnapshot::Layers(merge)) if merge.id() == id => {
                self.snapshot_outcome = Some(result);
            }
            // The snapshot was cancelled, so no client expects its result.
            unfinished => self.unfinished_snapshot = unfinished,
        }
    }

    /// Performs an action on a VM that is paused for a snapshot.
    pub(super) fn act_while_saving(&mut self, action: Action) -> Result<(), ActionError> {
        if action != Action::Pause {
            let state = self.state();
            return Err(if self.has_unknown_owner() {
                ActionError::NotAllowed { action, state }
            } else {
                ActionError::SnapshotInProgress
            });
        }
        if let Phase::Saving(saving) = &mut self.phase {
            saving.afterwards = Afterwards::StayPaused;
        }
        if let Some(Some(postponed)) = self.postponed() {
            postponed.afterwards = Afterwards::StayPaused;
        }
        Ok(())
    }

    /// Resumes a paused VM, if requested.
    pub(super) fn go_on(&mut self, afterwards: Afterwards) {
        if afterwards == Afterwards::Run
            && let Err(error) = self.perform(Action::Resume)
        {
            log::warn!("cannot resume the VM after its pause: {error}");
        }
    }

    /// Brings the machine to rest, and returns it with the intended state of the VM afterwards. The
    /// VM has no machine until the caller returns it.
    ///
    /// The guest may have released devices or rebooted immediately before the pause. The caller
    /// must therefore check again what it knows about the devices.
    pub(super) fn come_to_rest(
        &mut self,
        released: Released,
    ) -> Result<(RestingMachine, Afterwards), Restless> {
        if self.unfinished_snapshot.is_some() {
            return Err(Restless::Saving);
        }
        if self.has_debugger() {
            return Err(Restless::Debugged);
        }
        let afterwards = match self.phase {
            Phase::Running(_) => Afterwards::Run,
            Phase::Paused(_) => Afterwards::StayPaused,
            Phase::Saving(_) if self.has_unknown_owner() => {
                return Err(Restless::Unchanged(MachineError::OwnerUnknown));
            }
            Phase::Saving(_) => return Err(Restless::Saving),
            Phase::Planned(_) | Phase::Created(_) | Phase::Stopped(..) => {
                return Err(Restless::State(self.state()));
            }
        };
        // On failure the VM has stopped, which the match below detects.
        let _ = self.act(Action::Pause);
        // The guest may have powered off immediately before the pause.
        self.process_events();
        if released == Released::Removed {
            self.remove_all_ejected();
        }
        let machine = match self.take_phase() {
            Phase::Paused(machine) => machine,
            // The guest panicked immediately before the pause.
            Phase::Saving(mut saving) => {
                saving.afterwards = afterwards;
                self.phase = Phase::Saving(saving);
                return Err(Restless::Saving);
            }
            phase => {
                self.phase = phase;
                return Err(Restless::State(self.state()));
            }
        };
        match machine.rest() {
            Ok(machine) => Ok((machine, afterwards)),
            Err((
                machine,
                error @ (MachineError::DeviceStuck { .. } | MachineError::VhostNotStopped { .. }),
            )) => {
                self.phase = Phase::Paused(machine);
                self.go_on(afterwards);
                Err(Restless::Unchanged(error))
            }
            Err((_, error)) => {
                self.end(StopReason::Failed, Some(error));
                Err(Restless::Ended)
            }
        }
    }
}

#[cfg(test)]
mod tests;
