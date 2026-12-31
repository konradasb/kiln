//! The states of a VM as its users see them, the actions between them, and the end of a VM.

use std::fmt::{self, Display, Formatter};

use kiln_error_codes::ErrorCode;
use thiserror::Error;

use crate::MachineError;

/// The states of a VM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VmState {
    /// The VM has never run.
    Created,
    /// The VM is running.
    Running,
    /// The VM is paused.
    Paused,
    /// The VM has stopped.
    Stopped,
}

/// The end of a VM.
#[derive(Debug)]
pub struct Stop {
    /// The reason.
    pub reason: StopReason,
    /// The error, if there was one.
    pub error: Option<MachineError>,
    /// The exit code that the guest has reported before it powered off, if any. Only a guest whose
    /// init process is `kiln-agent` does this.
    pub exit_code: Option<u8>,
}

/// The reasons for the end of a VM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StopReason {
    /// The guest powered off the machine.
    PoweredOff,
    /// The guest rebooted.
    Rebooted,
    /// The guest kernel panicked, or a vCPU shut down after a triple fault.
    Crashed,
    /// The user killed the VM.
    Killed,
    /// Kiln or the host failed.
    Failed,
    /// The VM runs on the destination of its migration.
    Migrated,
    /// The deadline of the VM has passed.
    Deadline,
}

/// The actions on a VM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    /// Boots the guest, for the first time or after a stop.
    Start,
    /// Pauses the VM.
    Pause,
    /// Resumes the VM after a pause.
    Resume,
    /// Requests a shutdown of the guest through the ACPI power button. The guest may take its time
    /// or ignore the request.
    ShutDown,
}

/// The reason why an action failed.
#[derive(Debug, Error)]
pub enum ActionError {
    /// The state of the VM does not allow the action.
    #[error("the VM is {state} and cannot {action}")]
    NotAllowed {
        /// The action.
        action: Action,
        /// The state of the VM.
        state: VmState,
    },
    /// The VM has stopped, and cannot be started again.
    #[error("the VM has stopped, and its process cannot start it again")]
    MachineGone,
    /// A snapshot of the VM is in progress.
    #[error("a snapshot of the VM is in progress")]
    SnapshotInProgress,
    /// A debugger controls when the guest runs.
    #[error("a debugger is attached to the VM, and controls when the guest runs")]
    DebuggerAttached,
    /// The deadline of the VM has passed, and the guest must not run.
    #[error("the deadline of the VM has passed")]
    DeadlinePassed,
    /// The VM was released to the destination of a migration, and another VM uses its disks now.
    #[error("the VM may run on the destination of its migration: {0}")]
    DisksInUse(MachineError),
    /// The action failed, and the VM has stopped.
    #[error("the VM has stopped: {message}")]
    Failed {
        /// The code of the error.
        code: ErrorCode,
        /// The text of the error. The error itself is in the [`Stop`] of the VM.
        message: String,
        /// The fix, if the text does not contain it.
        fix: Option<String>,
    },
}

impl Action {
    /// Returns the name of the span of the action.
    pub(super) fn span_name(self) -> &'static str {
        match self {
            Self::Start => "vm.start",
            Self::Pause => "vm.pause",
            Self::Resume => "vm.resume",
            Self::ShutDown => "vm.shut_down",
        }
    }
}

impl ActionError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotAllowed { .. } | Self::MachineGone => ErrorCode::StateNotAllowed,
            Self::SnapshotInProgress => ErrorCode::SnapshotInProgress,
            Self::DebuggerAttached => ErrorCode::DebuggerAttached,
            Self::DeadlinePassed => ErrorCode::DeadlinePassed,
            Self::DisksInUse(_) => ErrorCode::MigrationOutcomeUnknown,
            Self::Failed { code, .. } => *code,
        }
    }

    /// Returns the fix, if the text of the error does not contain it.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::DeadlinePassed => Some(super::deadline::FIX.to_owned()),
            Self::Failed { fix, .. } => fix.clone(),
            _ => None,
        }
    }
}

impl Display for VmState {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Created => "created",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
        })
    }
}

impl Display for Action {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Start => "be started",
            Self::Pause => "be paused",
            Self::Resume => "be resumed",
            Self::ShutDown => "shut down",
        })
    }
}
