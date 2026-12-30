//! Release builds: static binaries for Linux, and the program for macOS.

use std::error::Error;
use std::path::PathBuf;
use std::process::Command;

use crate::architecture::Architecture;
use crate::macos_signature;
use crate::process::{self, ProcessError};

/// The Rust target of the program for macOS.
const MACOS_TARGET: &str = "aarch64-apple-darwin";

/// Builds the release binary of a package, and returns its path.
pub(crate) fn release(architecture: Architecture, package: &str) -> Result<PathBuf, ProcessError> {
    build_with("build", architecture.target(), package)
}

/// Builds `kiln` for macOS, and returns its path.
///
/// `cargo zigbuild` contains the interfaces of the system libraries, so the build requires neither
/// a Mac nor the SDK of Apple. The signature permits the creation of VMs.
pub(crate) fn release_for_macos() -> Result<PathBuf, Box<dyn Error>> {
    let program = build_with("zigbuild", MACOS_TARGET, "kiln")?;
    macos_signature::sign(&program, "kiln")?;
    Ok(program)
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
