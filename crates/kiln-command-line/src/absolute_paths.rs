//! Absolute paths for the process of a VM, which has another working directory than the command.

use std::path::{self, Path, PathBuf};
use std::{env, io};

use crate::failure::{Failure, host_failure};

/// Returns the directory to which the relative paths of the command line refer.
pub(crate) fn current_directory() -> Result<PathBuf, Failure> {
    env::current_dir().map_err(|error| unknown_directory(&error))
}

/// Returns the absolute path of a file. The file does not have to exist.
pub(crate) fn absolute(path: &Path) -> Result<PathBuf, Failure> {
    path::absolute(path).map_err(|error| unknown_directory(&error))
}

/// Returns the failure for an unknown current directory, for example a removed one.
fn unknown_directory(error: &io::Error) -> Failure {
    host_failure("to determine the current directory", error)
}
