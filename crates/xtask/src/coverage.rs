//! Measures which lines of each crate the tests execute, with those that boot guests.
//!
//! The compiler adds counters to the tests and to `kiln`. Each process maps its counters from a
//! file, so those of killed processes, forks and confined threads are complete. The development
//! machine then combines the files of all processes. See decision 0233.

mod executed_lines;
mod llvm_tools;
mod report;
mod test_code;

use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use clap::Args;

use self::llvm_tools::LlvmTools;
use self::report::Report;
use crate::environment::Selection;
use crate::kvm_tests::{self, COVERAGE_PROFILES, Instrumentation};
use crate::process;

/// The directory for the combined profile and the lcov file, relative to the workspace root.
const DIRECTORY: &str = ".lab/coverage";

/// The executed lines in the format of lcov, which editors can display.
const LCOV_FILE: &str = "lcov.info";

/// The options for the measurement.
#[derive(Args, Debug)]
pub(crate) struct Options {
    /// The environment.
    #[command(flatten)]
    on: Selection,
    /// Also write the table to `docs/test-coverage.md`. This requires a clean working tree, because
    /// the page names the commit, and all tests.
    #[arg(long, conflicts_with = "arguments")]
    publish: bool,
    /// Arguments for each test binary, after `--`.
    #[arg(last = true)]
    arguments: Vec<String>,
}

/// Runs the tests, and prints the share of executed lines of each crate. If some tests fail, the
/// report still appears, but is not published.
pub(crate) fn run(options: Options) -> Result<(), Box<dyn Error>> {
    // These errors must not appear only after minutes of tests.
    let tools = LlvmTools::find()?;
    let commit = options.publish.then(clean_commit).transpose()?;
    let environment = options.on.environment();
    let architecture = environment.architecture()?;
    let profiles = environment.results().join(COVERAGE_PROFILES);
    remove_directory(&profiles)?;

    let tested = kvm_tests::run(environment, Instrumentation::Coverage, options.arguments);
    if !has_files(&profiles) {
        tested?;
        return Err("the tests have written no coverage profiles".into());
    }
    let root = process::workspace_root();
    let programs = programs(&Instrumentation::Coverage.directory(architecture))?;
    let directory = root.join(DIRECTORY);
    let combined = tools.combine(&profiles, &directory)?;
    let lcov = tools.export(&combined, &programs, &root.join("crates"))?;
    let lcov_file = directory.join(LCOV_FILE);
    fs::write(&lcov_file, &lcov)?;
    let report = Report::new(root, &executed_lines::parse(&lcov))?;
    print!("{}", report.text());
    println!("lcov file: {}", lcov_file.display());
    tested?;
    if let Some(commit) = commit {
        let date = process::output(Command::new("date").arg("+%F"))?;
        let place = format!("`{}` ({})", environment.name(), architecture.name());
        report.publish(root, date.trim(), &commit, &place)?;
    }
    Ok(())
}

/// Returns the short hash of the current commit. Fails if a tracked file has changes, because the
/// commit would then not describe the measured code.
fn clean_commit() -> Result<String, Box<dyn Error>> {
    let mut status = Command::new("git");
    status.args(["status", "--porcelain", "--untracked-files=no"]);
    if !process::output(&mut status)?.is_empty() {
        return Err(
            "`--publish` requires a working tree without changes: commit them first".into(),
        );
    }
    let commit = process::output(Command::new("git").args(["rev-parse", "--short=8", "HEAD"]))?;
    Ok(commit.trim().to_owned())
}

/// Removes a directory if it exists.
fn remove_directory(directory: &Path) -> io::Result<()> {
    match fs::remove_dir_all(directory) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Returns whether a directory exists and is not empty.
fn has_files(directory: &Path) -> bool {
    fs::read_dir(directory).is_ok_and(|mut entries| entries.next().is_some())
}

/// Returns the programs with counters in a directory of `kvm_tests::build`: `kiln`, and the tests
/// in Rust. The files of the other tests have an extension.
fn programs(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let mut programs = vec![directory.join("programs/kiln")];
    for entry in fs::read_dir(directory.join("tests"))? {
        let path = entry?.path();
        if path.extension().is_none() {
            programs.push(path);
        }
    }
    Ok(programs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_rust_programs_have_counters() {
        let name = format!("kiln-coverage-programs-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        let tests = directory.join("tests");
        assert!(!has_files(&tests));
        fs::create_dir_all(&tests).unwrap();
        assert!(!has_files(&tests));
        for file in [
            "go-sdk.test",
            "kiln_acpi-147459c27b614e01",
            "python-sdk.pyz",
        ] {
            fs::write(tests.join(file), "").unwrap();
        }
        assert!(has_files(&tests));
        let expected = ["programs/kiln", "tests/kiln_acpi-147459c27b614e01"];
        let expected = expected.map(|path| directory.join(path));
        assert_eq!(programs(&directory).unwrap(), expected);
        remove_directory(&directory).unwrap();
        remove_directory(&directory).unwrap();
    }
}
