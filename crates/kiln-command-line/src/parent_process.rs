//! The dependence of a VM process on the command that has started it.
//!
//! A killed command cannot clean up. Without a signal, its process would keep the name of a VM that
//! does not exist, and no command could find this process. Linux sends the signal, and on macOS a
//! thread of the process does.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

use std::env;
use std::io::ErrorKind;
use std::process::{self, Command};

use rustix::process::{Signal, getppid};

use crate::failure::{Failure, host_failure};
#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

/// The time for which a VM process depends on its parent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Dependence {
    /// The process is killed if the parent ends before the VM exists.
    UntilCreation,
    /// The process shuts the VM down when the parent ends.
    Permanent,
}

impl Dependence {
    /// Returns the environment variable with the process ID of the parent.
    fn variable(self) -> &'static str {
        match self {
            Self::UntilCreation => "KILN_CREATOR",
            Self::Permanent => "KILN_PARENT",
        }
    }

    /// Selects this dependence for a new process. Linux observes the thread that starts the
    /// process, so this thread must not end before the VM exists.
    pub(crate) fn select_for(self, command: &mut Command) {
        command.env(self.variable(), process::id().to_string());
    }

    /// Requests a signal for the end of the parent, if the parent has selected this dependence.
    /// Returns whether it has.
    fn observe(self) -> Result<bool, Failure> {
        let Ok(parent) = env::var(self.variable()) else {
            return Ok(false);
        };
        let signal = match self {
            Self::UntilCreation => Signal::KILL,
            Self::Permanent => Signal::TERM,
        };
        let failed = |error| host_failure("to observe the parent process", &error);
        system::request_signal(signal).map_err(failed)?;
        // The parent may have ended before the request.
        let current = getppid().map(|parent| parent.as_raw_nonzero().to_string());
        if current != Some(parent) {
            return Err(failed(ErrorKind::NotFound.into()));
        }
        Ok(true)
    }
}

/// Makes this process depend on its parent as the parent has selected, and returns the dependence.
/// It belongs to the calling thread, which must be the main thread.
pub(crate) fn observe_parent() -> Result<Option<Dependence>, Failure> {
    for dependence in [Dependence::Permanent, Dependence::UntilCreation] {
        if dependence.observe()? {
            return Ok(Some(dependence));
        }
    }
    Ok(None)
}

/// Ends the dependence of this process on its parent. The main thread must call this function, and
/// cannot do so after its confinement.
pub(crate) fn outlive_parent() -> Result<(), Failure> {
    system::withdraw_request()
        .map_err(|error| host_failure("to outlive the parent process", &error))
}
