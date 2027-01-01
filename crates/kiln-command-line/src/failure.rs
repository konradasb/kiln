//! Failures of commands and their presentation.

mod of_vm_process;

use std::fmt::{self, Display, Formatter};
use std::io;
use std::process::ExitCode;

use kiln_error_codes::ErrorCode;
use kiln_sdk::{AgentError, Error as ClientError, Refusal as VsockRefusal, VsockError};
use kiln_snapshot::{FileError, ReceiveError, StreamError};
use kiln_spec::SpecError;

use crate::terminal_text::escape_line;
use crate::vm_client::is_gone;

/// The error codes of the guest agent.
const AGENT_CODES: [ErrorCode; 6] = [
    ErrorCode::AgentNotReached,
    ErrorCode::AgentRefused,
    ErrorCode::FilesNotCopied,
    ErrorCode::AgentTooOld,
    ErrorCode::GuestDataTooLarge,
    ErrorCode::ProgramNotStarted,
];

/// The fix for a guest in which no program listens on the port of the agent.
const START_AGENT: &str = "start `kiln-agent` in the guest, or try again if it is still booting";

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
    /// Adds the name of the VM to the failure, unless the problem already begins with it.
    pub(crate) fn about(self, name: &str) -> Self {
        let problem = self.detail.strip_prefix("VM ").unwrap_or(&self.detail);
        if problem.starts_with(&format!("`{name}` ")) {
            return self;
        }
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
        let (code, fix) = match &error {
            ReceiveError::Stream(error) => (error.code(), None),
            ReceiveError::File(FileError { source, .. }) => {
                (ErrorCode::SnapshotNotWritten, fix_of_output(source))
            }
        };
        Self::of(code, &error, fix)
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

/// Returns the fix for a new file or directory that cannot be created.
pub(crate) fn fix_of_output(error: &io::Error) -> Option<String> {
    let exists = error.kind() == io::ErrorKind::AlreadyExists;
    exists.then(|| "specify a new path, or remove what exists there".to_owned())
}

impl From<ClientError> for Failure {
    fn from(error: ClientError) -> Self {
        let (code, fix) = match &error {
            error if is_gone(error) => {
                let fix =
                    "check the path, or start the process again, for example with its service";
                (Some(ErrorCode::ProcessGone), Some(fix.to_owned()))
            }
            ClientError::SnapshotFile { source, .. } | ClientError::Overlay { source, .. } => {
                (error.code(), fix_of_output(source))
            }
            error => (error.code(), None),
        };
        let (detail, fix) = match error {
            // The message can be from a process that a guest has compromised.
            ClientError::Problem(problem) => (
                escape_line(&problem.detail),
                problem.fix.as_deref().map(escape_line),
            ),
            ClientError::HostDevice(error) => (error.to_string(), error.fix()),
            other => (escape_line(&other.to_string()), fix),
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
        let has_no_agent = matches!(
            &error,
            AgentError::NotReached(VsockError::Refused { reason, .. })
                if *reason == VsockRefusal::PortClosed
        );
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
            fix: has_no_agent.then(|| START_AGENT.to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use kiln_sdk::{AgentRefusal, Reason};

    use super::*;

    #[test]
    fn the_name_of_a_vm_is_not_repeated() {
        for (detail, expected) in [
            ("VM `web` does not exist", "VM `web` does not exist"),
            ("`web` has stopped", "`web` has stopped"),
            ("`web1` has stopped", "web: `web1` has stopped"),
            ("the guest is busy", "web: the guest is busy"),
        ] {
            let failure = Failure::of(ErrorCode::VmNotFound, &detail, None);
            assert_eq!(failure.about("web").detail, expected);
        }
    }

    #[test]
    fn an_existing_output_has_a_fix() {
        let fix = |kind: io::ErrorKind| {
            let path = "web.snapshot".into();
            let source = kind.into();
            Failure::from(ClientError::SnapshotFile { path, source }).fix
        };
        let existing = fix(io::ErrorKind::AlreadyExists).unwrap();
        assert!(existing.contains("a new path"), "{existing}");
        assert_eq!(fix(io::ErrorKind::PermissionDenied), None);
    }

    #[test]
    fn a_guest_without_an_agent_has_a_fix() {
        let error = |reason| {
            let refused = VsockError::Refused { port: 1023, reason };
            Failure::from(AgentError::NotReached(refused))
        };
        let closed = error(VsockRefusal::PortClosed);
        assert_eq!(closed.code, ErrorCode::AgentNotReached);
        assert_eq!(closed.fix.as_deref(), Some(START_AGENT));
        assert_eq!(error(VsockRefusal::TooManyConnections).fix, None);
    }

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
