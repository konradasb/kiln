//! Release builds: static binaries for Linux, and the client for macOS.

use std::path::PathBuf;
use std::process::Command;

use crate::architecture::Architecture;
use crate::process::{self, ProcessError};

/// The Rust target of the client for macOS.
const MACOS_TARGET: &str = "aarch64-apple-darwin";

/// Builds the release binary of a package, and returns its path.
pub(crate) fn release(architecture: Architecture, package: &str) -> Result<PathBuf, ProcessError> {
    build_with("build", architecture.target(), package)
}

/// Builds `kiln` for macOS, where it manages VMs on other hosts, and returns its path.
///
/// `cargo zigbuild` contains the interfaces of the system libraries, so the build requires neither
/// a Mac nor the SDK of Apple. The linker signs the program ad hoc, without which macOS would not
/// run it.
pub(crate) fn release_for_macos() -> Result<PathBuf, ProcessError> {
    build_with("zigbuild", MACOS_TARGET, "kiln")
}

/// Builds the release binary of a package with this command of Cargo, and returns its path.
fn build_with(command: &str, target: &str, package: &str) -> Result<PathBuf, ProcessError> {
    process::run(Command::new("cargo").args([
        command,
        "--release",
        "--package",
        package,
        "--target",
        target,
    ]))?;
    Ok(process::workspace_root()
        .join("target")
        .join(target)
        .join("release")
        .join(package))
}
