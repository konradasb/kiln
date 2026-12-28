//! Runs the fuzz targets in `fuzz/` for a limited time.
//!
//! The pinned stable toolchain is sufficient, because it supports all compiler flags that libFuzzer
//! requires. libFuzzer itself is written in C++. On Linux, the system compiler builds it. On other
//! systems, `cargo zigbuild` provides the compiler. See decision 0025.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use clap::Args;

use crate::architecture::Architecture;
use crate::environment::{Environment, Files, Job, Program};
use crate::kvm_tests::gather;
use crate::process;

/// The directory for the programs, relative to the workspace root.
const PROGRAMS_DIRECTORY: &str = ".lab/fuzz";

/// The directory with the sources of the fuzz targets, relative to the workspace root.
const SOURCES: &str = "fuzz/fuzz_targets";

/// The directory with the initial inputs for some targets, relative to the workspace root.
const SEEDS: &str = "fuzz/seeds";

/// The minimum glibc version for programs that are cross-compiled.
const GLIBC_VERSION: &str = "2.36";

/// Compiler flags that record the executed code and the operands of comparisons in the format of
/// libFuzzer.
const COVERAGE_FLAGS: &str = "--cfg=fuzzing -Cpasses=sancov-module \
    -Cllvm-args=-sanitizer-coverage-level=4 \
    -Cllvm-args=-sanitizer-coverage-inline-8bit-counters \
    -Cllvm-args=-sanitizer-coverage-pc-table \
    -Cllvm-args=-sanitizer-coverage-trace-compares";

/// The options for fuzzing.
#[derive(Args, Debug)]
pub(crate) struct Options {
    /// Duration per target, in seconds. Three targets run in parallel.
    #[arg(long, default_value_t = 20)]
    seconds: u32,
    /// Names of the targets [default: all targets].
    targets: Vec<String>,
}

/// Builds the targets, and fuzzes them. Inputs that failed are among the results.
pub(crate) fn run(environment: Environment, options: &Options) -> Result<(), Box<dyn Error>> {
    environment.check_available()?;
    let programs = build(environment.architecture()?, options)?;
    let root = process::workspace_root();
    let gathered = root.join(PROGRAMS_DIRECTORY);
    gather(&programs, &gathered)?;
    environment.run(&[Job {
        files: vec![
            Files::Directory {
                from: gathered,
                to: "fuzz/programs",
            },
            Files::Directory {
                from: root.join(SEEDS),
                to: "fuzz/seeds",
            },
        ],
        program: Program::Script("lab/test-scripts/run-fuzzers.sh"),
        arguments: vec!["fuzz".to_owned(), options.seconds.to_string()],
        variables: &[],
        results: &["fuzz/failures", "fuzz/logs"],
    }])
}

/// Builds the targets, and returns the paths of their programs.
fn build(architecture: Architecture, options: &Options) -> Result<Vec<PathBuf>, Box<dyn Error>> {
    let targets = if options.targets.is_empty() {
        all_targets(&process::workspace_root().join(SOURCES))?
    } else {
        options.targets.clone()
    };
    let target = architecture.fuzz_target();
    let (subcommand, versioned_target) = if cfg!(target_os = "linux") {
        ("build", target.to_owned())
    } else {
        ("zigbuild", format!("{target}.{GLIBC_VERSION}"))
    };
    let mut command = Command::new("cargo");
    command
        .args([subcommand, "--package", "kiln-fuzz", "--profile", "fuzz"])
        .args(["--features", "libfuzzer", "--target", &versioned_target])
        // The flags apply to all crates, so the build cannot share files with other builds.
        .args(["--target-dir", "target/fuzz"])
        .env("RUSTFLAGS", COVERAGE_FLAGS);
    for name in &targets {
        command.args(["--bin", name]);
    }
    process::run(&mut command)?;
    let programs = process::workspace_root()
        .join("target/fuzz")
        .join(target)
        .join("fuzz");
    Ok(targets.iter().map(|name| programs.join(name)).collect())
}

/// Returns the names of all targets. Each target has one source file.
fn all_targets(sources: &Path) -> Result<Vec<String>, Box<dyn Error>> {
    let mut targets = Vec::new();
    for entry in fs::read_dir(sources)? {
        let path = entry?.path();
        let name = path.file_stem().and_then(|name| name.to_str());
        targets.push(
            name.ok_or("a source file of a fuzz target has an invalid name")?
                .to_owned(),
        );
    }
    targets.sort();
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_source_file_is_a_target() {
        let targets = all_targets(&process::workspace_root().join(SOURCES)).unwrap();
        assert!(targets.contains(&"virtqueue".to_owned()), "{targets:?}");
        let manifest = process::workspace_root().join("fuzz/Cargo.toml");
        let manifest = fs::read_to_string(manifest).unwrap();
        for target in &targets {
            assert!(manifest.contains(&format!("name = \"{target}\"")));
        }
    }
}
