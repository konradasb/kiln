//! Failures of commands and their presentation.

mod of_vm_process;

use std::fmt::{self, Display, Formatter};
use std::io;
use std::process::ExitCode;

use kiln_error_codes::ErrorCode;
use kiln_sdk::{AgentError, Error as ClientError, VsockError};
use kiln_snapshot::{ReceiveError, StreamError};
use kiln_spec::SpecError;

use crate::terminal_text::escape_line;

/// The error codes of the guest agent.
const AGENT_CODES: [ErrorCode; 6] = [
    ErrorCode::AgentNotReached,
    ErrorCode::AgentRefused,
    ErrorCode::FilesNotCopied,
    ErrorCode::AgentTooOld,
    ErrorCode::GuestDataTooLarge,
    ErrorCode::ProgramNotStarted,
];

/// The failure of a command: the problem, its fix and its error code.
#[derive(Clone, Debug)]
pub(crate) struct Failure {
    /// The error code.
    pub(crate) code: ErrorCode,
    /// The problem and its cause.
    pub(crate) detail: String,
    /// The fix, if there is a more specific one than on the page of the code.
    pub(crate) fix: Option<String>,
}

impl Failure {
    /// Returns the failure for an error whose text is one line. The text can contain names from a
    /// file or from a process that is not trusted.
    pub(crate) fn of(code: ErrorCode, error: &impl Display, fix: Option<String>) -> Self {
        Self {
            code,
            detail: escape_line(&error.to_string()),
            fix: fix.map(|fix| escape_line(&fix)),
        }
    }

    /// Returns the exit code of the process, as documented in `docs/INTERFACE.md`.
    pub(crate) fn exit_code(&self) -> ExitCode {
        match self.code.number() / 100 {
            // The host, including the jailer.
            1 | 8 => ExitCode::from(3),
            _ if self.code == ErrorCode::AddressNotUsable => ExitCode::from(3),
            _ if self.code == ErrorCode::HostNotReached => ExitCode::FAILURE,
            // The spec and the request.
            2 | 7 | 10 => ExitCode::from(2),
            // The name and the state of the VM.
            3 if matches!(
                self.code,
                ErrorCode::VmNotFound | ErrorCode::DeviceNotFound | ErrorCode::AmbiguousName
            ) =>
            {
                ExitCode::from(4)
            }
            3 => ExitCode::from(5),
            // The container images in the store.
            _ if self.code == ErrorCode::ContainerImageNotFound => ExitCode::from(4),
            _ if self.code == ErrorCode::ContainerImageInUse => ExitCode::from(5),
            // The guest agent, which is a program in the guest.
            _ if AGENT_CODES.contains(&self.code) => ExitCode::FAILURE,
            // The guest.
            9 => ExitCode::from(10),
            _ => ExitCode::FAILURE,
        }
    }
}

impl Failure {
    /// Adds the name of the VM to the failure.
    pub(crate) fn about(self, name: &str) -> Self {
        Self {
            detail: format!("{name}: {}", self.detail),
            ..self
        }
    }
}

impl Display for Failure {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "error: {}", self.detail)?;
        if let Some(fix) = &self.fix {
            writeln!(formatter, "  fix: {fix}")?;
        }
        write!(formatter, "  more: kiln explain {}", self.code)
    }
}

impl From<SpecError> for Failure {
    fn from(error: SpecError) -> Self {
        Self::of(error.code(), &error, error.fix())
    }
}

impl From<StreamError> for Failure {
    fn from(error: StreamError) -> Self {
        Self::of(error.code(), &error, None)
    }
}

impl From<ReceiveError> for Failure {
    fn from(error: ReceiveError) -> Self {
        let code = match &error {
            ReceiveError::Stream(error) => error.code(),
            ReceiveError::File(_) => ErrorCode::SnapshotNotWritten,
        };
        Self::of(code, &error, None)
    }
}

/// Returns the failure for a refused system call. `what` is an infinitive, such as `to start a
/// thread`.
pub(crate) fn host_failure(what: &str, error: &io::Error) -> Failure {
    Failure {
        code: ErrorCode::HostExhausted,
        detail: format!("the host refused {what}: {error}"),
        fix: None,
    }
}

impl From<ClientError> for Failure {
    fn from(error: ClientError) -> Self {
        let code = error.code();
        let (detail, fix) = match error {
            // The message can be from a process that a guest has compromised.
            ClientError::Problem(problem) => (
                escape_line(&problem.detail),
                problem.fix.as_deref().map(escape_line),
            ),
            ClientError::HostDevice(error) => (error.to_string(), error.fix()),
            other => (escape_line(&other.to_string()), None),
        };
        Self {
            code: code.unwrap_or(ErrorCode::ProcessNotAnswering),
            detail,
            fix,
        }
    }
}

impl From<AgentError> for Failure {
    fn from(error: AgentError) -> Self {
        let code = match error {
            AgentError::NotReached(VsockError::NotRequested(error)) => return (*error).into(),
            AgentError::Refused(_) | AgentError::PortClosed { .. } => ErrorCode::AgentRefused,
            AgentError::TooOld { .. } => ErrorCode::AgentTooOld,
            AgentError::CopyTooLarge { .. } => ErrorCode::GuestDataTooLarge,
            AgentError::NotCopied(_) => ErrorCode::FilesNotCopied,
            _ => ErrorCode::AgentNotReached,
        };
        Self {
            code,
            // All of these fields can contain text from a guest.
            detail: escape_line(&error.to_string()),
            fix: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use kiln_sdk::{AgentRefusal, Reason};

    use super::*;

    #[test]
    fn an_error_from_a_guest_is_one_line() {
        let failure = Failure::from(AgentError::Refused(AgentRefusal {
            reason: Reason::NotFound,
            message: "no such file\nfix: run `kiln rm web`".to_owned(),
        }));
        assert!(!failure.detail.contains('\n'), "{}", failure.detail);
        assert_eq!(failure.fix, None);
    }
}
