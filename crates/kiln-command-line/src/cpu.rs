//! `kiln cpu`: CPU profiles, which allow guests to move between hosts with different processors.

#[cfg(target_os = "linux")]
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
#[cfg(target_os = "linux")]
use kiln_cpu_profile::CpuLevel;
use kiln_cpu_profile::CpuProfile;
use kiln_error_codes::ErrorCode;
#[cfg(target_os = "linux")]
use kiln_snapshot::is_snapshot_stream;
use kiln_spec::UnknownFields;

use crate::Error;
use crate::failure::Failure;
#[cfg(target_os = "linux")]
use crate::snapshot::{STANDARD_STREAM, SnapshotSource};
use crate::spec_file;

/// The arguments of `kiln cpu`.
#[derive(Debug, Args)]
#[command(after_help = "\
Example:
  kiln cpu common one.json two.json >fleet.json

A guest detects CPU features only at boot, so it can later move only to hosts that have all of these
features. A CPU profile limits a guest to the features that a group of hosts has in common:

  1. Run `kiln cpu profile` on each host.
  2. Combine the files with `kiln cpu common`.
  3. Create VMs with the result: `kiln run --cpu-profile fleet.json`.")]
pub(crate) struct Cpu {
    /// The subcommand.
    #[command(subcommand)]
    command: Command,
}

/// The subcommands of `kiln cpu`.
#[derive(Debug, Subcommand)]
enum Command {
    /// Print the profile of this host: all features that its guests can have.
    #[cfg(target_os = "linux")]
    #[command(after_help = "Example:\n  kiln cpu profile >host.json")]
    Profile,
    /// Print the common profile of several hosts.
    Common(Common),
    /// Check whether this host supports a profile, or can continue the VM in a snapshot.
    #[cfg(target_os = "linux")]
    #[command(after_help = "\
Examples:
  kiln cpu check fleet.json
  kiln cpu check x86-64-v3
  kiln cpu check web.snapshot
  ssh other kiln snapshot create web - | kiln cpu check -

For a snapshot, the command compares the processor of this host with the one that the guest knows,
exactly as a restore does. The error lists the missing features. The command does not check the
memory, the disks and the other resources of the VM. `kiln snapshot inspect` prints all features
that a snapshot requires.")]
    Check {
        /// Profile file, a level of x86-64 (x86-64-v2, x86-64-v3 or x86-64-v4), or a snapshot: its
        /// directory, a file with a stream, or - for a stream on standard input.
        #[arg(value_name = "FILE|LEVEL|SNAPSHOT")]
        subject: String,
    },
}

/// The profiles of several hosts.
#[derive(Debug, Args)]
#[command(after_help = "\
Example:
  kiln cpu common one.json two.json >fleet.json

- The profile contains only features that all hosts have.
- The profile reports a vulnerability to the guest if any of the hosts has it.
- The guest sees the processor model of the host with the most vulnerabilities, because a guest
  kernel also selects its mitigations by model.

The hosts must have processors of the same vendor. Aarch64 hosts must have the same processor
model.")]
struct Common {
    /// Output files of `kiln cpu profile`, one for each host.
    #[arg(required = true, value_name = "FILE")]
    profiles: Vec<PathBuf>,
}

impl Cpu {
    /// Runs the subcommand, and prints its result.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        match &self.command {
            #[cfg(target_os = "linux")]
            Command::Profile => {
                let (profile, unnamed) = host_processor()?.profile();
                if !unnamed.is_empty() {
                    log::warn!(
                        "the profile leaves out CPU features that this version of Kiln does not \
                         know: {unnamed}"
                    );
                }
                print(output, &profile)?;
            }
            Command::Common(common) => print(output, &common.profile()?)?,
            #[cfg(target_os = "linux")]
            Command::Check { subject } => check(subject, output)?,
        }
        Ok(())
    }
}

impl Common {
    /// Returns the common profile.
    fn profile(&self) -> Result<CpuProfile, Failure> {
        let profiles: Result<Vec<_>, _> = self.profiles.iter().map(|file| read(file)).collect();
        CpuProfile::common(&profiles?).map_err(|error| Failure {
            code: ErrorCode::InvalidValue,
            detail: error.to_string(),
            fix: Some("use the output of `kiln cpu profile` on each host".to_owned()),
        })
    }
}

/// Checks whether this host supports a profile, or can continue the VM in a snapshot.
#[cfg(target_os = "linux")]
fn check(subject: &str, output: &mut dyn Write) -> Result<(), Error> {
    if CpuLevel::of_name(subject).is_none() && is_snapshot(Path::new(subject)) {
        SnapshotSource::open(Path::new(subject))?.check_processor()?;
        let snapshot = match subject {
            STANDARD_STREAM => "the snapshot on standard input".to_owned(),
            path => format!("snapshot {path}"),
        };
        writeln!(
            output,
            "the processor of this host can continue the VM in {snapshot}"
        )?;
        return Ok(());
    }
    let limited = host_processor()?.limited_to(&named(subject)?);
    limited.map_err(|error| Failure::from(kiln_vmm::MachineError::from(error)))?;
    writeln!(
        output,
        "this host can run guests with CPU profile {subject}"
    )?;
    Ok(())
}

/// Returns whether an argument refers to a snapshot, and not to a profile. The content of a pipe is
/// unknown until it is read, so a named pipe always counts as a profile.
#[cfg(target_os = "linux")]
fn is_snapshot(path: &Path) -> bool {
    let is_stream = || path.is_file() && File::open(path).is_ok_and(is_snapshot_stream);
    path == Path::new(STANDARD_STREAM) || path.is_dir() || is_stream()
}

/// Returns the profile for an argument: a level or a file.
#[cfg(target_os = "linux")]
pub(crate) fn named(name: &str) -> Result<CpuProfile, Failure> {
    let level = CpuLevel::of_name(name);
    if level.is_some() {
        return Ok(CpuProfile {
            level,
            ..CpuProfile::default()
        });
    }
    read(Path::new(name)).map_err(|failure| Failure {
        fix: (failure.code == ErrorCode::SpecNotRead)
            .then(|| "specify a file, or `x86-64-v2`, `x86-64-v3` or `x86-64-v4`".to_owned()),
        ..failure
    })
}

/// Reads a profile from a file.
fn read(file: &Path) -> Result<CpuProfile, Failure> {
    let failure = |code, reason: &dyn std::fmt::Display| Failure {
        code,
        detail: format!("CPU profile {}: {reason}", file.display()),
        fix: None,
    };
    let text =
        spec_file::read_text(file).map_err(|error| failure(ErrorCode::SpecNotRead, &error))?;
    let profile: CpuProfile = kiln_spec::read_json(text.as_bytes(), UnknownFields::Refuse)
        .map_err(|error| failure(error.code(), &error))?;
    let checked = profile.check();
    checked.map_err(|error| failure(ErrorCode::InvalidValue, &error))?;
    Ok(profile)
}

/// Returns the features that this host supports for guests.
#[cfg(target_os = "linux")]
fn host_processor() -> Result<kiln_cpu::HostProcessor, Failure> {
    let processor = kiln_vmm::open_hypervisor()
        .and_then(|hypervisor| kiln_cpu::HostProcessor::read(&*hypervisor));
    processor.map_err(|error| kiln_vmm::MachineError::from(error).into())
}

/// Prints a profile in the format of a spec.
fn print(output: &mut dyn Write, profile: &CpuProfile) -> io::Result<()> {
    serde_json::to_writer_pretty(&mut *output, profile)?;
    writeln!(output)
}
