//! The passt program of the host, and the age of its version.

use std::env;
use std::path::Path;
use std::process::{Command, Stdio};

use rustix::fs::{Access, access};

use crate::PROGRAM;

/// The release date of the first version that uploads without a stall, as `YYYYMMDD`. Earlier
/// versions wait for a retransmission of the guest each time the host cannot send all data at once.
const FIRST_FAST_VERSION: &str = "20260507";

/// The state of passt on the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Installation {
    /// passt is not installed.
    Missing,
    /// passt is older than May 2026. Uploads of a guest are slow.
    Outdated,
    /// passt is recent, or its version has an unknown format.
    Recent,
}

impl Installation {
    /// Searches for passt, and executes it to find out its version.
    #[must_use]
    pub fn of_this_host() -> Self {
        if !is_installed() {
            return Self::Missing;
        }
        let mut command = Command::new(PROGRAM);
        let command = command.arg("--version").stdin(Stdio::null());
        command.output().map_or(Self::Recent, |output| {
            Self::with_version(&String::from_utf8_lossy(&output.stdout))
        })
    }

    /// Returns the state for the output of `passt --version`. Versions from 2025 write nothing if
    /// the output is a pipe.
    fn with_version(output: &str) -> Self {
        // `2026_05_07.1afd4ed`, `0^20260507.g1afd4ed-1.fc44` or `0.0~git20250503.587980c-2`
        let version = output.lines().next().unwrap_or_default().replace('_', "");
        let mut numbers = version.split(|character: char| !character.is_ascii_digit());
        let date = numbers.find(|number| number.len() == FIRST_FAST_VERSION.len());
        match date {
            Some(date) if date < FIRST_FAST_VERSION => Self::Outdated,
            None if version.is_empty() => Self::Outdated,
            _ => Self::Recent,
        }
    }
}

/// Returns whether passt is installed.
#[must_use]
pub fn is_installed() -> bool {
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path).any(|directory| is_program(&directory.join(PROGRAM)))
}

/// Returns whether the path is a file that this process may execute.
fn is_program(path: &Path) -> bool {
    path.is_file() && access(path, Access::EXEC_OK).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_age_of_a_version_is_known_in_the_formats_of_the_distributions() {
        for outdated in [
            "",
            "passt 2026_01_20.386b5f5\n",
            "passt 0^20260120.g386b5f5-1.fc43.x86_64\n",
            "passt 0.0~git20250503.587980c-2\nCopyright Red Hat\n",
        ] {
            assert_eq!(Installation::with_version(outdated), Installation::Outdated);
        }
        for recent in [
            "passt 2026_05_07.1afd4ed\nCopyright Red Hat\n",
            "passt 0^20261223.g4f22a85-1.fc44.x86_64-pasta\n",
            "passt unknown version\n",
        ] {
            assert_eq!(Installation::with_version(recent), Installation::Recent);
        }
    }
}
