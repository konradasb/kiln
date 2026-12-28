//! Tests Kiln with the kernels and the init systems of common Linux distributions.
//!
//! The other tests use a guest that Kiln itself builds. Its kernel contains all drivers, so it
//! needs no initramfs, and hides problems that the guests of users have. Docker builds each
//! distribution from its current packages, which is the reason that this task is not part of
//! `cargo xtask test`.

use std::error::Error;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use clap::Args;
use clap::builder::PossibleValuesParser;

use crate::architecture::Architecture;
use crate::build;
use crate::environment::{Environment, Files, Job, Program};
use crate::process::{self, ProcessError};

/// The distributions, which are the names of the stages in the `Dockerfile`.
const NAMES: [&str; 8] = [
    "debian-13",
    "ubuntu-24.04",
    "ubuntu-26.04",
    "alpine-3.25",
    "fedora-44",
    "rocky-9",
    "rocky-10",
    "amazon-2023",
];

/// The directory with the sources, relative to the workspace root.
const SOURCES_DIRECTORY: &str = "guest/distributions";

/// The directory for the archives, relative to the workspace root. It has a subdirectory for each
/// architecture.
const ARCHIVES_DIRECTORY: &str = ".lab/distributions";

/// The distributions to test.
#[derive(Args, Debug)]
pub(crate) struct Options {
    /// Names of the distributions [default: all].
    #[arg(value_parser = PossibleValuesParser::new(NAMES))]
    names: Vec<String>,
}

/// Builds the distributions, and tests them.
pub(crate) fn run(environment: Environment, options: &Options) -> Result<(), Box<dyn Error>> {
    environment.check_tests()?;
    let architecture = environment.architecture()?;
    let names = if options.names.is_empty() {
        NAMES.map(str::to_owned).to_vec()
    } else {
        options.names.clone()
    };
    let archives = build_archives(architecture, &names)?;
    environment.run(&[Job {
        files: vec![
            Files::Single {
                from: archives,
                to: "distributions",
            },
            Files::Single {
                from: vec![build::release(architecture, "kiln")?],
                to: "programs",
            },
        ],
        program: Program::PrivilegedScript("lab/test-scripts/try-distributions.sh"),
        arguments: names,
        variables: &[],
        results: &["distribution-logs"],
    }])
}

/// Builds an archive for each distribution, one after another: together, their containers would
/// need more than 10 GB of disk space at once.
fn build_archives(
    architecture: Architecture,
    names: &[String],
) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let directory = process::workspace_root()
        .join(ARCHIVES_DIRECTORY)
        .join(architecture.name());
    let programs = directory.join("programs");
    fs::create_dir_all(&programs)?;
    fs::copy(
        build::release(architecture, "kiln-agent")?,
        programs.join("kiln-agent"),
    )?;
    let mut archives = Vec::new();
    for name in names {
        let archive = directory.join(format!("{name}.tar.gz"));
        build_archive(architecture, name, &programs, &archive)?;
        archives.push(archive);
    }
    Ok(archives)
}

/// Builds the archive with the files of a distribution.
///
/// Docker writes a tar archive instead of a disk image, because it copies the holes of a sparse
/// file as data.
fn build_archive(
    architecture: Architecture,
    name: &str,
    programs: &Path,
    archive: &Path,
) -> Result<(), Box<dyn Error>> {
    let root = process::workspace_root();
    let context = |name: &str, directory: &Path| format!("{name}={}", directory.display());
    let platform = format!("linux/{}", architecture.go_name());
    let partial = archive.with_extension("partial");
    let mut build = Command::new("docker");
    build
        .args(["build", "--quiet", "--platform", &platform])
        .args(["--build-arg", &format!("DISTRIBUTION={name}")])
        .args(["--build-context", &context("programs", programs)])
        .args([
            "--build-context",
            &context("packages", &root.join("release/packages")),
        ])
        .args(["--output", "type=tar,dest=-"])
        .arg(root.join(SOURCES_DIRECTORY))
        .stdout(Stdio::piped());
    let mut running = build.spawn()?;
    let output = running.stdout.take().ok_or("docker has no output")?;
    let mut compress = Command::new("gzip");
    compress
        .arg("-1")
        .stdin(output)
        .stdout(File::create(&partial)?);
    process::run(&mut compress)?;
    let status = running.wait()?;
    if !status.success() {
        let command = process::command_line(&build);
        return Err(ProcessError::Failed { command, status }.into());
    }
    fs::rename(partial, archive)?;
    println!("built {}", archive.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_distribution_is_a_stage_of_the_dockerfile() {
        let file = process::workspace_root()
            .join(SOURCES_DIRECTORY)
            .join("Dockerfile");
        let file = fs::read_to_string(file).unwrap();
        let stages = file.lines().filter_map(|line| line.strip_prefix("FROM "));
        let stages = stages.filter_map(|stage| stage.split_once(" AS "));
        let mut stages: Vec<_> = stages.map(|(_, name)| name).collect();
        assert_eq!(stages.pop(), Some("system"));
        stages.sort_unstable();
        let mut names = NAMES;
        names.sort_unstable();
        assert_eq!(stages, names);
    }
}
