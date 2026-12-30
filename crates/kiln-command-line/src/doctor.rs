//! `kiln doctor`: checks whether this host can run VMs, and suggests fixes.
//!
//! KVM and `io_uring` are tested, not derived from permissions, because a container or a
//! security module can forbid operations that the file permissions allow.

mod disk_requests;
mod finding;
mod guest_memory;
mod host_files;
mod image_files;
mod isolation;
mod kvm;
mod path_rules;
mod userspace_network;

use std::io::{self, Write};

use clap::{Args, ValueEnum};
use kiln_error_codes::ErrorCode;

use crate::Error;
use crate::failure::Failure;
use finding::{Finding, Verdict};
use host_files::HostFiles;

/// The arguments of `kiln doctor`.
#[derive(Debug, Args)]
#[command(after_help = "Examples:
  kiln doctor
  kiln doctor --output json

The exit code is 3 if this host cannot run VMs.")]
pub(crate) struct Doctor {
    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Table)]
    output: OutputFormat,
}

/// The output formats.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum OutputFormat {
    /// A table.
    Table,
    /// JSON.
    Json,
}

impl Doctor {
    /// Checks the host, and prints the findings.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let mut findings = vec![
            kvm::check(),
            disk_requests::check(),
            path_rules::check(),
            userspace_network::check(),
            image_files::check(),
        ];
        findings.extend(guest_memory::check());
        findings.extend(HostFiles::of_this_host().check());
        let printed = match self.output {
            OutputFormat::Table => print_table(&findings, output),
            OutputFormat::Json => print_json(&findings, output),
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
    }
    Ok(())
}

/// Prints the findings as a JSON document.
fn print_json(findings: &[Finding], output: &mut dyn Write) -> io::Result<()> {
    serde_json::to_writer_pretty(&mut *output, findings)?;
    writeln!(output)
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

#[cfg(test)]
mod tests;
