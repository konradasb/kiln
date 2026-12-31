//! The actions on a VM, and its end.
//!
//! An action replaces the phase of the VM: a machine in one state becomes a machine in another
//! state, or the VM stops with the reason of the failure.

use std::collections::BTreeMap;

use kiln_spec::OnStop;
use kiln_trace::{enter, try_in_span};

use super::panic_reaction::PanicReaction;
use super::{Action, ActionError, Phase, Stop, StopReason, Vm, VmState};
use crate::machine::PowerOff;
use crate::vcpus::PAUSE_TIMEOUT;
use crate::{MachineError, PausedMachine};

impl Vm {
    /// Creates the devices and vCPUs of a planned VM, and starts the remaining work of a boot in
    /// the background, if the VM is new. [`Action::Start`] does the same, so an earlier call only
    /// makes the start faster. This work delays the caller, so the caller should do urgent work
    /// first, such as the response to a client.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses an operation. The VM has stopped in this case.
    pub fn prepare_to_run(&mut self) -> Result<(), ActionError> {
        let _entered = enter(self.creation_trace);
        self.assemble()?;
        let result = match &mut self.phase {
            Phase::Created(machine) => machine.prepare_to_run(),
            _ => Ok(()),
        };
        result.map_err(|error| self.fail(error))
    }

    /// Creates the devices and vCPUs of a planned VM.
    fn assemble(&mut self) -> Result<(), ActionError> {
        match self.take_phase() {
            Phase::Planned(machine) => {
                let spec = self.spec.clone();
                match try_in_span("vm.assemble", || machine.assemble(spec)) {
                    Ok(machine) => {
                        self.phase = Phase::Created(Box::new(machine));
                        Ok(())
                    }
                    Err(error) => Err(self.fail(error)),
                }
            }
            phase => {
                self.phase = phase;
                Ok(())
            }
        }
    }

    /// Resumes a paused machine, which the caller has taken from the VM. After an error, the caller
    /// must end the VM.
    ///
    /// If a part of the memory is lost, the VM gets the machine back, in contrast to a failed
    /// [`PausedMachine::resume`]. The VM can then be started again after its end.
    pub(super) fn resume_machine(&mut self, machine: PausedMachine) -> Result<Phase, MachineError> {
        if let Err(error) = machine.memory().check_content() {
            self.phase = Phase::Paused(Box::new(machine));
            return Err(error.into());
        }
        Ok(Phase::Running(Box::new(machine.resume()?)))
    }

    /// Ends the VM after an error, and returns the error of the action.
    pub(super) fn fail(&mut self, error: MachineError) -> ActionError {
        let failure = ActionError::Failed {
            code: error.code(),
            message: error.to_string(),
            fix: error.fix(),
        };
        self.end(StopReason::Failed, Some(error));
        failure
    }

    /// Makes the next [`Action::Resume`] of a restored VM or a paused clone faster, by placing the
    /// doorbells of its devices in advance. KVM needs about 0.1 ms for each. Does nothing in any
    /// other state, or if the doorbells are placed.
    pub fn prepare_to_resume(&self) {
        if let Phase::Paused(machine) = &self.phase {
            machine.place_doorbells();
        }
    }

    /// Performs an action. An action that has already taken effect succeeds, so a client can repeat
    /// a request after a lost response.
    ///
    /// # Errors
    ///
    /// Fails if the state does not allow the action, or if the action fails. The VM has stopped in
    /// the second case.
    pub fn act(&mut self, action: Action) -> Result<(), ActionError> {
        try_in_span(action.span_name(), || self.act_within_span(action))
    }

    /// Performs an action, unless a snapshot or a debugger controls the VM.
    fn act_within_span(&mut self, action: Action) -> Result<(), ActionError> {
        if action == Action::Resume {
            self.take_back().map_err(ActionError::DisksInUse)?;
        }
        if self.must_stand_still() {
            return self.act_while_saving(action);
        }
        if self.has_debugger() {
            return self.act_while_debugged(action);
        }
        self.perform(action)
    }

    /// Performs an action, also for a debugger.
    pub(super) fn perform(&mut self, action: Action) -> Result<(), ActionError> {
        if matches!(action, Action::Start | Action::Resume) && self.has_passed_deadline() {
            return Err(ActionError::DeadlinePassed);
        }
        self.assemble()?;
        let pause_limit = self.pause_limit();
        let result = match (action, self.take_phase()) {
            (Action::Start, Phase::Created(machine)) | (Action::Resume, Phase::Paused(machine)) => {
                self.resume_machine(*machine)
            }
            (Action::Start, Phase::Stopped(_, Some(machine))) => machine
                .turn_on()
                .and_then(PausedMachine::resume)
                .map(|machine| Phase::Running(Box::new(machine))),
            (Action::Start, phase @ Phase::Stopped(_, None)) => {
                self.phase = phase;
                return Err(ActionError::MachineGone);
            }
            (Action::Pause, Phase::Running(machine)) => machine
                .pause_within(pause_limit)
                .map(|machine| Phase::Paused(Box::new(machine))),
            (Action::ShutDown, Phase::Running(machine)) => {
                machine.press_power_button();
                Ok(Phase::Running(machine))
            }
            (Action::Start | Action::Resume, phase @ Phase::Running(_))
            | (Action::Pause, phase @ Phase::Paused(_))
            | (Action::ShutDown, phase @ Phase::Stopped(..)) => Ok(phase),
            (action, phase) => {
                self.phase = phase;
                let state = self.state();
                return Err(ActionError::NotAllowed { action, state });
            }
        };
        match result {
            Ok(phase) => {
                self.phase = phase;
                Ok(())
            }
            Err(error) => Err(self.fail(error)),
        }
    }

    /// Kills the VM. When this method returns, all output of the guest has been written.
    pub fn kill(&mut self) {
        if self.state() != VmState::Stopped {
            self.end(StopReason::Killed, None);
        }
    }

    /// Stops the VM. The machine is powered off, or dropped if it is no longer necessary. If the VM
    /// was just handed over to the destination of a migration, that is the reason for the end.
    pub(super) fn end(&mut self, reason: StopReason, error: Option<MachineError>) {
        if self.has_moved_at_last() {
            return;
        }
        let has_powered_off = reason == StopReason::PoweredOff;
        let mut stop = Stop {
            reason,
            error,
            exit_code: self.reported_exit_code().filter(|_| has_powered_off),
        };
        if self.is_released() {
            // The disks may belong to the destination of the migration, so nothing is written to
            // them any more. The drop of the machine closes the connection.
            self.phase = Phase::Stopped(stop, None);
            self.adopt_devices();
            return;
        }
        let _ = self.interrupt_snapshot();
        self.panic_reaction = PanicReaction::Complete;
        let debugger = self.debugger.take();
        let was_debugged = debugger.is_some();
        if let Some(debugger) = debugger {
            debugger.exit(reason);
        }
        let machine = match self.take_phase() {
            Phase::Created(machine) | Phase::Paused(machine) => Some(Ok(*machine)),
            // The memory for which a vCPU may be waiting is no longer necessary.
            Phase::Running(machine) => Some(machine.pause_within(PAUSE_TIMEOUT)),
            Phase::Planned(_) | Phase::Saving(_) | Phase::Stopped(..) => None,
        };
        // With `on_stop = exit`, the process ends too, so the machine is not necessary. An overlay,
        // however, must still receive the last writes of the guest.
        let has_overlay = self.spec.disks.iter().any(|disk| disk.overlay.is_some());
        let is_needed = self.spec.lifecycle.on_stop != Some(OnStop::Exit) || has_overlay;
        let machine = machine.filter(|_| is_needed);
        let machine = machine.and_then(|machine| {
            let stopped = machine.and_then(|mut machine| {
                let detached = if was_debugged {
                    machine.end_debugging(&BTreeMap::new())
                } else {
                    Ok(())
                };
                // The machine is powered off after an error too, because this writes the disks.
                let PowerOff { machine, written } = machine.turn_off();
                if let Err(error) = written {
                    log::error!("{error}");
                    stop.error.get_or_insert(error);
                }
                detached.and(machine)
            });
            stopped
                .inspect_err(|error| log::warn!("the VM cannot be started again: {error}"))
                .ok()
        });
        self.phase = Phase::Stopped(stop, machine.map(Box::new));
        self.adopt_devices();
    }

    /// Returns the exit code that the guest has reported since its boot, if any.
    fn reported_exit_code(&self) -> Option<u8> {
        let vsock = self.parts()?.io_devices().vsock.as_ref()?;
        vsock.reported_exit_code()
    }
}

#[cfg(test)]
mod tests;
