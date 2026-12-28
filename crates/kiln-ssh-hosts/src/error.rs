//! Errors of requests to a host.

use std::fmt::Display;
use std::io;

use kiln_api::Problem;
use kiln_error_codes::ErrorCode;
use kiln_sdk::Error as ClientError;
use thiserror::Error;

/// The error of a request to a host. The texts can contain text from the host.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum HostError {
    /// There is no connection to the host.
    #[error("cannot connect to the host `{host}`: {reason}")]
    NotReached {
        /// The name of the host.
        host: String,
        /// The reason, usually from `ssh`.
        reason: String,
    },
    /// The host did not answer within the time limit.
    #[error("the host `{host}` did not answer in time")]
    TimedOut {
        /// The name of the host.
        host: String,
    },
    /// The host has no `kiln` program.
    #[error("Kiln is not installed on the host `{host}`")]
    NoKiln {
        /// The name of the host.
        host: String,
    },
    /// The version of Kiln on the host does not know the command.
    #[error("Kiln on the host `{host}` is too old for this operation: {reason}")]
    TooOld {
        /// The name of the host.
        host: String,
        /// The message of Kiln.
        reason: String,
    },
    /// The answer of the host is not the expected one.
    #[error("invalid answer of the host `{host}`: {reason}")]
    InvalidAnswer {
        /// The name of the host.
        host: String,
        /// The reason.
        reason: String,
    },
    /// Kiln on the host reported at least one failure.
    #[error("on the host `{host}`: {}", details(.problems))]
    Failed {
        /// The name of the host.
        host: String,
        /// The failures. Commands in their fixes run on this computer.
        problems: Vec<Problem>,
    },
}

/// Returns the texts of several failures.
fn details(problems: &[Problem]) -> String {
    let details: Vec<_> = problems.iter().map(|problem| &*problem.detail).collect();
    details.join("; ")
}

impl HostError {
    /// Returns the code of the error. There is none if a newer Kiln on the host sent a code that
    /// this version does not know.
    #[must_use]
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Failed { problems, .. } => problems.first()?.code.parse().ok(),
            _ => Some(ErrorCode::HostNotReached),
        }
    }

    /// Returns the fix of the error, if there is a more specific one than on the page of its code.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::NotReached { .. } | Self::InvalidAnswer { .. } => None,
            Self::TimedOut { host } => Some(format!(
                "check the connection with `kiln --host {host} version`"
            )),
            Self::NoKiln { host } => Some(format!(
                "install it there, in a directory that `ssh` commands have in their PATH, such as \
                 /usr/local/bin, and check it with `kiln --host {host} version`"
            )),
            Self::TooOld { .. } => {
                Some("install the version of this client on the host, or a later one".to_owned())
            }
            Self::Failed { problems, .. } => problems.first()?.fix.clone(),
        }
    }

    /// Returns the error for a host without a connection.
    pub(crate) fn not_reached(host: &str, reason: impl Display) -> Self {
        Self::NotReached {
            host: host.to_owned(),
            reason: reason.to_string(),
        }
    }

    /// Returns the error for a host that is too slow.
    pub(crate) fn timed_out(host: &str) -> Self {
        Self::TimedOut {
            host: host.to_owned(),
        }
    }

    /// Returns the error for a host without Kiln.
    pub(crate) fn no_kiln(host: &str) -> Self {
        Self::NoKiln {
            host: host.to_owned(),
        }
    }

    /// Returns the error for a host with an old version.
    pub(crate) fn too_old(host: &str, reason: String) -> Self {
        Self::TooOld {
            host: host.to_owned(),
            reason,
        }
    }

    /// Returns the error for an answer that cannot be used.
    pub(crate) fn invalid_answer(host: &str, reason: impl Display) -> Self {
        Self::InvalidAnswer {
            host: host.to_owned(),
            reason: reason.to_string(),
        }
    }

    /// Returns the error for failures on the host. A command in a fix refers to the host itself, so
    /// it gets the option that runs it there.
    pub(crate) fn failed(host: &str, mut problems: Vec<Problem>) -> Self {
        for problem in &mut problems {
            let fix = problem.fix.as_mut();
            if let Some(fix) = fix {
                *fix = fix.replace("`kiln ", &format!("`kiln --host {host} "));
            }
        }
        Self::Failed {
            host: host.to_owned(),
            problems,
        }
    }
}

impl From<HostError> for ClientError {
    fn from(error: HostError) -> Self {
        let detail = error.to_string();
        let not_reached = |address, reason: String| Self::HostNotReached {
            address,
            source: io::Error::other(reason),
        };
        match error {
            HostError::Failed { host, problems } => match problems.into_iter().next() {
                Some(problem) => Self::Problem(Box::new(Problem { detail, ..problem })),
                None => not_reached(host, detail),
            },
            HostError::NotReached { host, reason } => not_reached(host, reason),
            HostError::TimedOut { host }
            | HostError::NoKiln { host }
            | HostError::TooOld { host, .. }
            | HostError::InvalidAnswer { host, .. } => not_reached(host, detail),
        }
    }
}
