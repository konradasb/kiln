//! The search for the program that serves a userspace network, and the age of its version.

use std::env;
use std::path::{Path, PathBuf};

use rustix::fs::{Access, access};

use crate::system::{PROGRAM, is_recent};

/// The state of the program on the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Installation {
    /// The program is not installed.
    Missing,
    /// The version is too old. passt before May 2026 is slow for uploads of a guest, and Kiln does
    /// not use gvproxy before version 0.9.0.
    Outdated,
    /// The version is recent, or has an unknown format.
    Recent,
}

impl Installation {
    /// Searches for the program, and executes it to find out its version.
    #[must_use]
    pub fn of_this_host() -> Self {
        if !is_installed() {
            Self::Missing
        } else if is_recent() {
            Self::Recent
        } else {
            Self::Outdated
        }
    }
}

/// Returns whether the program is installed.
#[must_use]
pub fn is_installed() -> bool {
    path_of_program().is_some()
}

/// Returns the path of the program in the first directory of `PATH` that contains it.
pub(crate) fn path_of_program() -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    let mut programs = env::split_paths(&path).map(|directory| directory.join(PROGRAM));
    programs.find(|program| is_program(program))
}

/// Returns whether the path is a file that this process may execute.
fn is_program(path: &Path) -> bool {
    path.is_file() && access(path, Access::EXEC_OK).is_ok()
}
