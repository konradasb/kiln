//! Stops of a guest under a debugger.
//!
//! The vCPUs report their traps as machine events. Several vCPUs can reach a trap at the same time,
//! and the guest can also reboot or panic then. The VM is therefore first paused, and the session
//! receives everything that has happened until the pause at once.

use std::mem;

use kiln_debugger::{Request, Stop, Trap};

use crate::events::{MachineEvent, MachineEvents};
use crate::lifecycle::panic_reaction::Ending;
use crate::lifecycle::{Action, Phase, Vm};
use crate::machine::DebuggedGuest;

/// A stop that the session does not know yet.
#[derive(Debug, Default)]
pub(super) struct PendingStop {
    /// The most important reason.
    reason: Option<Stop>,
    /// The first trap of each vCPU.
    traps: Vec<(usize, Trap)>,
    /// The event with which the guest has stopped its machine after a panic.
    ending: Ending,
}

impl PendingStop {
    /// Records a reason for the stop.
    fn note(&mut self, stop: Stop) {
        if stop == Stop::Reboot {
            // The traps and the panic concern the previous kernel.
            *self = Self::default();
        }
        // The guest continues after a trap that it has caused for itself, but not after a pause.
        // The session reports a breakpoint of the debugger in both cases.
        let importance = |stop: Stop| match stop {
            Stop::Trap => 0,
            Stop::Pause => 1,
            Stop::Panic => 2,
            Stop::Reboot => 3,
        };
        let known = self.reason;
        let known = known.filter(|known| importance(*known) > importance(stop));
        self.reason = known.or(Some(stop));
    }
}

impl Vm {
    /// Records a stop of the guest for the debugger, if there is one.
    pub(in crate::lifecycle) fn note_stop(&mut self, stop: Stop) {
        let Some(debugger) = &mut self.debugger else {
            return;
        };
        debugger.pending.note(stop);
    }

    /// Records a trap of a vCPU. Without a debugger, the trap belongs to a session that has ended,
    /// and the vCPU has continued since then.
    pub(in crate::lifecycle) fn note_trap(&mut self, vcpu_index: usize, trap: Trap) {
        self.note_stop(Stop::Trap);
        if let Some(debugger) = &mut self.debugger {
            let traps = &mut debugger.pending.traps;
            if traps.iter().all(|(known, _)| *known != vcpu_index) {
                traps.push((vcpu_index, trap));
            }
        }
    }

    /// Records that the guest has stopped its machine after a panic. Only the first event counts.
    pub(in crate::lifecycle) fn note_ending(&mut self, event: MachineEvent) {
        if let Some(debugger) = &mut self.debugger {
            let ending = &mut debugger.pending.ending;
            ending.get_or_insert_with(|| Box::new(event));
        }
    }

    /// Keeps the rest of the reaction to a panic until the debugger continues or detaches. Returns
    /// it if there is no debugger.
    pub(in crate::lifecycle) fn leave_to_debugger(&mut self, ending: Ending) -> Option<Ending> {
        match &mut self.debugger {
            Some(debugger) => {
                debugger.after_panic = Some(ending);
                None
            }
            None => Some(ending),
        }
    }

    /// Reports a recorded stop to the debugger. The guest continues at once if it has caused the
    /// stop for itself.
    pub(in crate::lifecycle) fn stop_for_debugger(&mut self) {
        while let Some(request) = self.report_to_debugger() {
            self.carry_out(request);
        }
    }

    /// Pauses the VM, and reports a recorded stop to the debugger. Returns the next request of the
    /// session, if it has one.
    pub(super) fn report_to_debugger(&mut self) -> Option<Request> {
        self.debugger.as_ref()?.pending.reason?;
        if matches!(self.phase, Phase::Running(_)) {
            // On failure the VM has stopped, and the session has ended.
            self.perform(Action::Pause).ok()?;
        }
        while let Some(event) = self.events().and_then(MachineEvents::take) {
            self.take_event(event);
        }
        let debugger = self.debugger.as_mut()?;
        let (Phase::Created(machine) | Phase::Paused(machine)) = &mut self.phase else {
            return None;
        };
        let pending = mem::take(&mut debugger.pending);
        let mut guest = DebuggedGuest(Some(machine));
        let stop = pending.reason?;
        let request = debugger.session.stopped(&mut guest, stop, &pending.traps);
        if self.has_due_panic() {
            // The memory contains no breakpoints now.
            self.save_after_panic(pending.ending);
        }
        request
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trap_does_not_replace_the_pause_by_a_client() {
        let reason_of = |stops: &[Stop]| {
            let mut pending = PendingStop::default();
            for stop in stops {
                pending.note(*stop);
            }
            pending.reason
        };
        assert_eq!(reason_of(&[Stop::Pause, Stop::Trap]), Some(Stop::Pause));
        assert_eq!(reason_of(&[Stop::Trap, Stop::Pause]), Some(Stop::Pause));
        assert_eq!(reason_of(&[Stop::Panic, Stop::Pause]), Some(Stop::Panic));
        assert_eq!(reason_of(&[Stop::Panic, Stop::Reboot]), Some(Stop::Reboot));
    }
}
