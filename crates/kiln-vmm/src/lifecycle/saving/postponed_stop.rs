//! The stop of a machine whose guest shuts down, resets or panics while its disks are being copied.
//!
//! The snapshot already contains the memory, and still needs the disks. The VM is therefore paused,
//! and the event takes effect at the end of the snapshot.

use super::{Afterwards, UnfinishedSnapshot};
use crate::MachineEvent;
use crate::lifecycle::{Action, Phase, Vm};

/// A stop of the machine that is delayed until the end of the snapshot. Without this delay, a
/// power-off of the guest would make the snapshot fail.
#[derive(Debug)]
pub(in crate::lifecycle) struct Postponed {
    /// The event.
    event: MachineEvent,
    /// The state of the VM after the event, if the guest has only rebooted.
    pub(super) afterwards: Afterwards,
}

impl Vm {
    /// Delays the stop of a machine until the end of the snapshot, and pauses the VM in the
    /// meantime.
    pub(in crate::lifecycle) fn postpone(&mut self, event: MachineEvent) {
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
    pub(super) fn catch_up(&mut self, postponed: Option<Box<Postponed>>) {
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

    /// Returns the place for a delayed event, while the disks are being copied.
    pub(super) fn postponed(&mut self) -> Option<&mut Option<Box<Postponed>>> {
        match &mut self.unfinished_snapshot {
            Some(UnfinishedSnapshot::Disks { postponed, .. }) => Some(postponed),
            Some(UnfinishedSnapshot::Memory(_) | UnfinishedSnapshot::Layers(_)) | None => None,
        }
    }
}
