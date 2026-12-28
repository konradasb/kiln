//! Writes the reference of all commands in `docs/commands.md`.
//!
//! The text comes from the definition of the command line. Most commands exist only on Linux, so
//! the generator runs in a container on a Mac. A test of `kiln-command-line` compares the file on
//! Linux.

use std::error::Error;
use std::fs;
use std::process::{Command, Stdio};

use crate::architecture::Architecture;
use crate::process;

/// The page, relative to the workspace root.
const PAGE: &str = "docs/commands.md";

/// Writes the page.
pub(crate) fn write() -> Result<(), Box<dyn Error>> {
    let root = process::workspace_root();
    let target = Architecture::of_this_machine().target();
    let mut command = Command::new("cargo");
    command
        .args(["run", "--quiet", "--package", "kiln-command-line"])
        .args(["--features", "reference", "--example", "command_reference"])
        .args(["--target", target])
        .stderr(Stdio::inherit());
    if !cfg!(target_os = "linux") {
        let variable = target.to_uppercase().replace('-', "_");
        command.env(
            format!("CARGO_TARGET_{variable}_RUNNER"),
            root.join("lab/test-scripts/run-in-container.sh"),
        );
    }
    fs::write(root.join(PAGE), process::output(&mut command)?)?;
    println!("wrote {PAGE}");
    Ok(())
}
