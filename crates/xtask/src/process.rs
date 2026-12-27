//! Execution of other programs, with their complete command line in errors.

use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus};

use thiserror::Error;

/// The error of a program that a task executed.
#[derive(Debug, Error)]
pub(crate) enum ProcessError {
    /// The program could not be started.
    #[error("cannot start `{command}`: {source}")]
    Start {
        /// The command line.
        command: String,
        /// The cause.
        source: io::Error,
    },
    /// The program returned a failure status.
    #[error("`{command}` failed with {status}")]
    Failed {
        /// The command line.
        command: String,
        /// The exit status.
        status: ExitStatus,
    },
}

/// Returns the root directory of the workspace.
pub(crate) fn workspace_root() -> &'static Path {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    package.ancestors().nth(2).unwrap_or(package)
}

/// Runs a command in the workspace root. Its output goes directly to the terminal.
pub(crate) fn run(command: &mut Command) -> Result<(), ProcessError> {
    run_in(workspace_root(), command)
}

/// Runs a command in a directory. Its output goes directly to the terminal.
pub(crate) fn run_in(directory: &Path, command: &mut Command) -> Result<(), ProcessError> {
    let status = command
        .current_dir(directory)
        .status()
        .map_err(|source| ProcessError::Start {
            command: command_line(command),
            source,
        })?;
    if status.success() {
        Ok(())
    } else {
        Err(ProcessError::Failed {
            command: command_line(command),
            status,
        })
    }
}

/// Runs a command in the workspace root, and returns its standard output.
pub(crate) fn output(command: &mut Command) -> Result<String, ProcessError> {
    let output = command
        .current_dir(workspace_root())
        .output()
        .map_err(|source| ProcessError::Start {
            command: command_line(command),
            source,
        })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(ProcessError::Failed {
            command: command_line(command),
            status: output.status,
        })
    }
}

/// Returns the command line for error messages, without quoting.
pub(crate) fn command_line(command: &Command) -> String {
    std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|word| word.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_names_the_command_and_its_status() {
        let error = run(Command::new("sh").args(["-c", "exit 3"])).unwrap_err();
        assert!(matches!(&error, ProcessError::Failed { status, .. } if status.code() == Some(3)));
        assert!(error.to_string().starts_with("`sh -c exit 3` failed"));
    }

    #[test]
    fn missing_program_is_reported_as_not_started() {
        let error = run(&mut Command::new("kiln-no-such-program")).unwrap_err();
        assert!(matches!(error, ProcessError::Start { .. }));
    }

    #[test]
    fn workspace_root_holds_the_lock_file() {
        assert!(workspace_root().join("Cargo.lock").is_file());
    }
}
