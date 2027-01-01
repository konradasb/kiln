//! `kiln doctor`: checks whether this host can run VMs, and suggests fixes.
//!
//! The hypervisor is tested, not derived from permissions, because a container or a security module
//! can forbid operations that the file permissions allow. The modules `linux` and `macos` have the
//! checks of each system.

mod finding;
mod image_files;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

use std::io::{self, Write};

use clap::Args;
use kiln_error_codes::ErrorCode;

use crate::Error;
use crate::failure::Failure;
use crate::output_format::{Format, write_document};
use finding::{Finding, Verdict};
#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

/// The arguments of `kiln doctor`.
#[derive(Debug, Args)]
#[command(after_help = "Examples:
  kiln doctor
  kiln doctor --output json

The exit code is 3 if this host cannot run VMs.")]
pub(crate) struct Doctor {
    /// Output format.
    #[arg(short, long, value_enum, default_value = "table")]
    output: Format,
}

impl Doctor {
    /// Checks the host, and prints the findings.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let findings = system::findings();
        let printed = match self.output {
            Format::Table => print_table(&findings, output),
            Format::Json => write_document(output, &findings),
        };
        // The exit code tells whether the host can run VMs, also if nobody reads the output.
        match failure(&findings) {
            Some(failure) => Err(failure.into()),
            None => Ok(printed?),
        }
    }
}

/// Prints a line for each finding, with a fix if one is necessary.
fn print_table(findings: &[Finding], output: &mut dyn Write) -> io::Result<()> {
    for finding in findings {
        let verdict = match finding.verdict {
            Verdict::Good => "ok",
            Verdict::Limited => "limited",
            Verdict::Failed => "FAILED",
        };
        writeln!(
            output,
            "{verdict:<8} {:<12} {}",
            finding.subject, finding.detail
        )?;
        if let Some(fix) = &finding.fix {
            writeln!(output, "{:<8} {:<12} fix: {fix}", "", "")?;
        }
        if let Some(fix) = &finding.permanent_fix {
            writeln!(output, "{:<8} {:<12} after a restart: {fix}", "", "")?;
        }
    }
    Ok(())
}

/// Returns an error if the host cannot run VMs.
fn failure(findings: &[Finding]) -> Option<Failure> {
    let mut codes = findings.iter().filter_map(|finding| finding.code);
    let code: ErrorCode = codes.next()?;
    Some(Failure {
        code,
        detail: "this host cannot run VMs yet".to_owned(),
        fix: None,
    })
}
