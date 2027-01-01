//! The checks that every commit must pass. They run in parallel.
//!
//! Each check that compiles code has its own target directory. With a common directory, the checks
//! would wait for the build lock of Cargo.

mod comment_width;
mod list;
mod proof_declarations;
mod report;
mod selection;
mod tool;

use std::collections::BTreeSet;
use std::io;
use std::panic::resume_unwind;
use std::thread;
use std::time::Instant;

use thiserror::Error;

use crate::architecture::Architecture;
use crate::node_package::{self, ToolsError};
use crate::process::{self, ProcessError};
use crate::tools::{self, MissingTools};
use list::{Check, TARGET};
use proof_declarations::DeclarationError;
use report::Report;
use selection::{all_names, select};
use tool::Tool;

pub(crate) use tool::uv;

/// The error of the checks.
#[derive(Debug, Error)]
pub(crate) enum CheckError {
    /// Some checks failed. Each has printed its own output.
    #[error("failed checks: {}", names.join(", "))]
    Failed {
        /// The names of the checks.
        names: Vec<&'static str>,
    },
    /// No check has this name.
    #[error("no check has `{name}` in its name. The checks are:\n  {}", all_names().join("\n  "))]
    Unknown {
        /// The name from the command line.
        name: String,
    },
    /// A program for the checks is not installed.
    #[error(transparent)]
    Missing(#[from] MissingTools),
    /// The program of a check did not start.
    #[error(transparent)]
    Process(#[from] ProcessError),
    /// A source file could not be read.
    #[error("cannot read the source files: {0}")]
    Source(#[source] io::Error),
    /// The tools of a Node.js package could not be installed.
    #[error(transparent)]
    Tools(#[from] ToolsError),
    /// The declarations of Kani could not be compiled.
    #[error(transparent)]
    Declarations(#[from] DeclarationError),
}

/// Runs the checks with these names, or all checks if there are none. Prints a report, which ends
/// with the output of the failed checks.
pub(crate) fn run(names: &[String]) -> Result<(), CheckError> {
    debug_assert_eq!(TARGET, Architecture::X86_64.target());
    let checks = select(names)?;
    let required: BTreeSet<_> = checks
        .iter()
        .flat_map(|check| check.required_tools())
        .copied()
        .collect();
    tools::require(&required)?;
    let reports: Vec<Result<Report, CheckError>> = thread::scope(|scope| {
        let running: Vec<_> = checks
            .into_iter()
            .map(|check| scope.spawn(|| run_one(check)))
            .collect();
        running
            .into_iter()
            .map(|thread| thread.join().unwrap_or_else(|panic| resume_unwind(panic)))
            .collect()
    });
    let reports: Vec<_> = reports.into_iter().collect::<Result<_, _>>()?;
    print!("{}", report::text(&reports));
    let failed = reports.iter().filter(|report| !report.has_passed);
    let names: Vec<_> = failed.map(|report| report.name).collect();
    if names.is_empty() {
        Ok(())
    } else {
        Err(CheckError::Failed { names })
    }
}

/// Runs a check.
fn run_one(check: &Check) -> Result<Report, CheckError> {
    let started = Instant::now();
    match check.tool {
        Tool::Npm | Tool::NpmExample => node_package::install_tools()?,
        Tool::NpmReference => node_package::install_reference_tools()?,
        Tool::NpmSite => node_package::install_site_tools()?,
        Tool::CargoProofs => proof_declarations::compile()?,
        _ => {}
    }
    let mut command = check.tool.command();
    command
        .args(check.arguments)
        .current_dir(process::workspace_root());
    let mut output = command.output().map_err(|source| ProcessError::Start {
        command: process::command_line(&command),
        source,
    })?;
    let mut has_passed = check.tool.has_passed(&output);
    if matches!(check.tool, Tool::CargoFormat) {
        let comments = comment_width::violations(process::workspace_root());
        let comments = comments.map_err(CheckError::Source)?;
        has_passed &= comments.is_empty();
        output.stdout.extend(comments.into_bytes());
    }
    Ok(Report {
        name: check.name,
        has_passed,
        output,
        elapsed: started.elapsed(),
    })
}

#[cfg(test)]
mod tests {
    use super::list::{CHECKS, PROOF_ARGUMENTS};
    use super::*;
    use crate::prove;

    #[test]
    fn the_checks_need_the_tools_that_doctor_requires() {
        let needed = CHECKS.iter().flat_map(Check::required_tools).copied();
        let needed: BTreeSet<_> = needed.collect();
        assert_eq!(needed, tools::required_for_all_checks());
    }

    #[test]
    fn the_types_of_all_proofs_are_checked() {
        let crates = process::workspace_root().join("crates");
        let (_, packages) = PROOF_ARGUMENTS.split_at(4);
        let packages: Vec<_> = packages
            .iter()
            .filter(|name| **name != "--package")
            .collect();
        assert_eq!(
            packages,
            prove::packages_with_proofs(&crates)
                .unwrap()
                .iter()
                .collect::<Vec<_>>()
        );
    }
}
