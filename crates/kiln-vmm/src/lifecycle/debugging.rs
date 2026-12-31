//! The debugger of a guest kernel.
//!
//! A debugger controls when the guest runs, so other operations that pause or resume the VM are
//! refused in the meantime ([`ErrorCode::DebuggerAttached`]). Breakpoint instructions are in the
//! guest memory only while the guest runs. A crash dump therefore never contains one, and neither
//! does a snapshot after the session.
//!
//! Without a debugger, no code of this module runs, and the vCPUs have no additional work.

mod connection;
mod stops;

use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;

use kiln_debugger::{Exit, HardwareBreakpoint, Request, Session, Stop as SessionStop, VcpuRun};
use kiln_error_codes::ErrorCode;
use kiln_spec::OnPanic;
use rustix::event::PollFlags;
use thiserror::Error;

use super::panic_reaction::Ending;
use super::saving::Afterwards;
use super::{Action, ActionError, Phase, StopReason, Vm, VmState};
use crate::MachineError;
use crate::machine::DebuggedGuest;
use connection::Connection;
use stops::PendingStop;

/// A debugger that attaches to a VM, with its connection.
#[derive(Debug)]
pub struct DebuggerClient {
    /// The connection, which must be non-blocking.
    pub stream: UnixStream,
    /// The bytes to send before the first packet.
    pub greeting: Vec<u8>,
    /// Input that the debugger has already sent.
    pub input: Vec<u8>,
}

/// The reason why a debugger cannot attach to a VM.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum DebuggerError {
    /// The VM has stopped.
    #[error("the VM is {0}, so a debugger cannot attach to it")]
    Ended(VmState),
    /// The VM has a debugger.
    #[error("a debugger is attached to the VM")]
    Attached,
    /// A snapshot of the VM is in progress.
    #[error("a snapshot of the VM is in progress")]
    SnapshotInProgress,
    /// The host cannot debug the guest. The VM continues.
    #[error(transparent)]
    Machine(#[from] MachineError),
    /// The VM could not be paused, and has stopped.
    #[error(transparent)]
    Pause(#[from] ActionError),
}

impl DebuggerError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Ended(_) => ErrorCode::StateNotAllowed,
            Self::Attached => ErrorCode::DebuggerAttached,
            Self::SnapshotInProgress => ErrorCode::SnapshotInProgress,
            Self::Machine(error) => error.code(),
            Self::Pause(error) => error.code(),
        }
    }

    /// Returns the fix, if the text of the error does not contain it.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::Machine(error) => error.fix(),
            Self::Pause(error) => error.fix(),
            _ => None,
        }
    }
}

/// An attached debugger.
#[derive(Debug)]
pub(super) struct Debugger {
    /// The connection.
    connection: Connection,
    /// The state of the protocol.
    session: Session,
    /// The state of the VM after the session.
    afterwards: Afterwards,
    /// The stop of the guest that the session does not know yet.
    pending: PendingStop,
    /// The remaining reaction to a panic, which waits until the debugger continues or detaches.
    after_panic: Option<Ending>,
}

impl Vm {
    /// Attaches a debugger, and pauses the VM for it. The debugger then controls when the guest
    /// runs. The VM must have a caller that waits for [`Self::debugger_interest`] and calls
    /// [`Self::serve_debugger`].
    ///
    /// # Errors
    ///
    /// Fails if the VM has stopped or has a debugger, if a snapshot is in progress, or if the host
    /// does not support breakpoints.
    pub fn attach_debugger(&mut self, client: DebuggerClient) -> Result<(), DebuggerError> {
        if self.debugger.is_some() {
            return Err(DebuggerError::Attached);
        }
        if self.is_being_saved() {
            return Err(DebuggerError::SnapshotInProgress);
        }
        if self.state() == VmState::Stopped {
            return Err(DebuggerError::Ended(VmState::Stopped));
        }
        self.prepare_to_run()?;
        let afterwards = match self.phase {
            Phase::Running(_) => Afterwards::Run,
            _ => Afterwards::StayPaused,
        };
        if afterwards == Afterwards::Run {
            self.perform(Action::Pause)?;
        }
        // The guest may have powered off or panicked immediately before the pause.
        self.take_events();
        let machine = match &mut self.phase {
            Phase::Created(machine) | Phase::Paused(machine) => machine,
            Phase::Saving(saving) => {
                saving.afterwards = afterwards;
                return Err(DebuggerError::SnapshotInProgress);
            }
            _ => return Err(DebuggerError::Ended(self.state())),
        };
        if let Err(error) = machine.prepare_for_debugger() {
            self.go_on(afterwards);
            return Err(error.into());
        }
        let mut session = Session::new(&mut DebuggedGuest(Some(machine)));
        session.receive(&client.input);
        self.debugger = Some(Box::new(Debugger {
            connection: Connection::new(client.stream, client.greeting),
            session,
            afterwards,
            pending: PendingStop::default(),
            after_panic: None,
        }));
        Ok(())
    }

    /// Returns whether a debugger is attached.
    #[must_use]
    pub fn has_debugger(&self) -> bool {
        self.debugger.is_some()
    }

    /// Returns the connection of the debugger and the events for which the caller must wait before
    /// the next call of [`Self::serve_debugger`]. Returns `None` if there is nothing to wait for.
    #[must_use]
    pub fn debugger_interest(&self) -> Option<(BorrowedFd<'_>, PollFlags)> {
        let debugger = self.debugger.as_ref()?;
        if matches!(self.phase, Phase::Saving(_)) {
            return None;
        }
        let events = debugger.connection.interest(&debugger.session);
        Some((debugger.connection.as_fd(), events))
    }

    /// Processes the input of the debugger, and sends the output for it, without blocking.
    pub fn serve_debugger(&mut self) {
        // A machine that is being saved has no registers for the debugger.
        if matches!(self.phase, Phase::Saving(_)) {
            return;
        }
        let Some(debugger) = &mut self.debugger else {
            return;
        };
        debugger.connection.receive(&mut debugger.session);
        while let Some(request) = self.next_debugger_request() {
            self.carry_out(request);
            self.stop_for_debugger();
        }
        if let Some(debugger) = &mut self.debugger {
            debugger.connection.send(&mut debugger.session);
            if debugger.connection.is_closed() {
                self.end_debugging();
            }
        }
    }

    /// Returns the next request of the debugger, if it has sent one.
    fn next_debugger_request(&mut self) -> Option<Request> {
        let debugger = self.debugger.as_mut()?;
        let machine = match &mut self.phase {
            Phase::Created(machine) | Phase::Paused(machine) => Some(&mut **machine),
            Phase::Saving(_) => return None,
            _ => None,
        };
        let request = debugger.session.next_request(&mut DebuggedGuest(machine));
        request.unwrap_or_else(|error| {
            log::warn!("the connection of the debugger is unusable: {error}");
            debugger.connection.close();
            None
        })
    }

    /// Carries out a request of the debugger.
    fn carry_out(&mut self, request: Request) {
        match request {
            Request::Run { vcpus, hardware } => {
                if let Err(error) = self.run_debugged(&vcpus, &hardware) {
                    log::warn!("the debugger cannot continue the guest: {error}");
                    self.note_stop(SessionStop::Pause);
                }
            }
            Request::Pause => self.note_stop(SessionStop::Pause),
            Request::Detach => self.end_debugging(),
            Request::Kill => self.end(StopReason::Killed, None),
        }
    }

    /// Runs the guest until its next stop.
    fn run_debugged(
        &mut self,
        vcpus: &[VcpuRun],
        hardware: &[HardwareBreakpoint],
    ) -> Result<(), ActionError> {
        let Some(debugger) = &mut self.debugger else {
            return Ok(());
        };
        debugger.afterwards = Afterwards::Run;
        if let Some(ending) = debugger.after_panic.take() {
            if self.spec.lifecycle.on_panic == OnPanic::Stop {
                self.end(StopReason::Crashed, Some(MachineError::GuestPanicked));
                return Ok(());
            }
            if let Some(event) = ending {
                // The guest has already reset its machine or powered it off.
                self.take_event(*event);
                return Ok(());
            }
        }
        // The memory must not contain breakpoints while the guest is halted.
        if self.has_passed_deadline() {
            return Err(ActionError::DeadlinePassed);
        }
        let (machine, action) = match &mut self.phase {
            Phase::Created(machine) => (machine, Action::Start),
            Phase::Paused(machine) => (machine, Action::Resume),
            _ => return Ok(()),
        };
        if let Err(error) = machine.debug(vcpus, hardware) {
            return Err(self.fail(error));
        }
        self.perform(action)
    }

    /// Performs an action of a client while a debugger is attached.
    pub(super) fn act_while_debugged(&mut self, action: Action) -> Result<(), ActionError> {
        match (action, &self.phase) {
            (Action::Start | Action::Resume, Phase::Running(_)) => Ok(()),
            (Action::Start | Action::Resume, _) => Err(ActionError::DebuggerAttached),
            (Action::ShutDown, _) => self.perform(action),
            (Action::Pause, _) => {
                if matches!(self.phase, Phase::Running(_)) {
                    self.note_stop(SessionStop::Pause);
                    self.stop_for_debugger();
                }
                if let Some(debugger) = &mut self.debugger {
                    debugger.afterwards = Afterwards::StayPaused;
                }
                match self.phase {
                    // The guest continues if it has reached a breakpoint of its own just before.
                    Phase::Running(_) | Phase::Paused(_) | Phase::Saving(_) => Ok(()),
                    _ => self.perform(action),
                }
            }
        }
    }

    /// Ends the session after the debugger has detached or its connection is lost. The guest gets
    /// its original instructions and its pending exceptions back, and continues unless it was
    /// paused before.
    fn end_debugging(&mut self) {
        self.note_stop(SessionStop::Pause);
        // The guest needs no request to continue, because it goes on without a debugger. The
        // request can contain exceptions for the guest, however.
        let unused = self.report_to_debugger();
        let Some(mut debugger) = self.debugger.take() else {
            return;
        };
        match &mut self.phase {
            Phase::Created(machine) | Phase::Paused(machine) => {
                let mut guest = DebuggedGuest(Some(machine));
                let exceptions = debugger.session.detach(&mut guest, unused);
                if let Err(error) = machine.end_debugging(&exceptions) {
                    let _ = self.fail(error);
                    return;
                }
            }
            Phase::Saving(_) => {
                // The guest has panicked just before. The session ends when it has been saved.
                debugger.connection.close();
                self.debugger = Some(debugger);
                return;
            }
            _ => return,
        }
        debugger.connection.send(&mut debugger.session);
        match debugger.after_panic {
            Some(ending) => self.end_panic_reaction(ending, debugger.afterwards),
            None => self.go_on(debugger.afterwards),
        }
    }
}

impl Debugger {
    /// Reports the end of the VM to the debugger.
    pub(super) fn exit(mut self, reason: StopReason) {
        self.session.exited(match reason {
            StopReason::PoweredOff | StopReason::Rebooted => Exit::PoweredOff,
            StopReason::Crashed => Exit::Crashed,
            StopReason::Killed
            | StopReason::Failed
            | StopReason::Migrated
            | StopReason::Deadline => Exit::Killed,
        });
        self.connection.send(&mut self.session);
    }
}
