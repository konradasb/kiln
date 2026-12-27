//! The development tools of the TypeScript package, such as its compiler, the tools that write its
//! reference documentation, and those of the website.
//!
//! npm installs the versions in the lock file. Several checks and the build of the tests require
//! the tools, and can run concurrently. They therefore share one installation.

use std::fs::{self, File};
use std::io;
use std::process::Command;

use thiserror::Error;

use crate::process::{self, ProcessError};

/// The package, relative to the workspace root.
pub(crate) const PACKAGE_DIRECTORY: &str = "sdk/typescript";

/// The package with the tools for the reference documentation, relative to the workspace root.
const REFERENCE_DIRECTORY: &str = "sdk/typescript/reference";

/// The package of the website, relative to the workspace root.
pub(crate) const SITE_DIRECTORY: &str = "site";

/// The lock file that prevents concurrent installations, relative to the workspace root.
const LOCK_FILE: &str = ".lab/node-modules.lock";

/// The copy of `package-lock.json` in `node_modules`. It exists only after a complete installation.
const INSTALLED_LOCK_FILE: &str = "node_modules/.kiln-package-lock.json";

/// The error of an installation.
#[derive(Debug, Error)]
pub(crate) enum ToolsError {
    /// npm failed.
    #[error(transparent)]
    Process(#[from] ProcessError),
    /// A file of the installation could not be read, written or locked.
    #[error("cannot install the tools of a Node.js package: {0}")]
    File(#[from] io::Error),
}

/// Installs the tools for development.
pub(crate) fn install_tools() -> Result<(), ToolsError> {
    install(PACKAGE_DIRECTORY)
}

/// Installs the tools for the reference documentation.
pub(crate) fn install_reference_tools() -> Result<(), ToolsError> {
    install(REFERENCE_DIRECTORY)
}

/// Installs the tools for the website.
pub(crate) fn install_site_tools() -> Result<(), ToolsError> {
    install(SITE_DIRECTORY)
}

/// Installs the dependencies of a package, unless the installed versions already match its lock
/// file.
fn install(directory: &str) -> Result<(), ToolsError> {
    let root = process::workspace_root();
    let package = root.join(directory);
    fs::create_dir_all(root.join(".lab"))?;
    // The lock is released when the file is closed.
    let lock = File::create(root.join(LOCK_FILE))?;
    lock.lock()?;
    let wanted = fs::read(package.join("package-lock.json"))?;
    let installed = package.join(INSTALLED_LOCK_FILE);
    if fs::read(&installed).is_ok_and(|installed| installed == wanted) {
        return Ok(());
    }
    process::run(
        Command::new("npm")
            .args(["--prefix", directory, "--loglevel=error"])
            // Installation scripts of dependencies are not necessary, and would execute untrusted
            // code.
            .args(["ci", "--ignore-scripts", "--no-audit", "--no-fund"]),
    )?;
    fs::write(installed, wanted)?;
    Ok(())
}
