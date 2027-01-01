//! Absolute paths for the process of a VM, which has another working directory than the command.

use std::env;
use std::path::{self, Path, PathBuf};

use crate::failure::{Failure, host_failure};

/// Returns the directory to which the relative paths of the command line refer.
pub(crate) fn current_directory() -> Result<PathBuf, Failure> {
    env::current_dir().map_err(|error| host_failure("to determine the current directory", &error))
}

/// Returns the absolute path of a file. The file does not have to exist.
pub(crate) fn absolute(path: &Path) -> Result<PathBuf, Failure> {
    path::absolute(path).map_err(|error| host_failure("to resolve a path", &error))
}
