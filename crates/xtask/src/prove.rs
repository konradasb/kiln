//! Runs the proofs with Kani, in the modules `proofs` of the crates.
//!
//! Most of these crates compile only for Linux, and Kani cannot cross-compile. The proofs therefore
//! run in a container, also on Linux: `lab/proofs/Dockerfile` pins Kani for all machines. See
//! decision 0223.

use std::error::Error;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

use clap::Args;

use crate::guest;
use crate::process::{self, ProcessError};

/// The directory with the `Dockerfile`, relative to the workspace root.
const IMAGE_DIRECTORY: &str = "lab/proofs";

/// The file name of the modules with proofs.
const PROOFS: &str = "proofs.rs";

/// The start of the line that names the next proof in the output of Kani.
const NEXT_PROOF: &str = "Checking harness ";

/// The end of the line with the number of reachable cover properties.
const COVERED: &str = " cover properties satisfied";

/// The options for proofs.
#[derive(Args, Debug)]
pub(crate) struct Options {
    /// Parts of the names of the proofs [default: all proofs].
    names: Vec<String>,
}

/// Runs the proofs one after another. Fails if a proof fails, or if it is vacuous.
pub(crate) fn run(options: &Options) -> Result<(), Box<dyn Error>> {
    let root = process::workspace_root();
    let image = guest::build_image(&root.join(IMAGE_DIRECTORY), "proofs")?;
    let mut command = Command::new("docker");
    command
        .args(["run", "--rm"])
        // The build in the container leaves no files that belong to root in the repository.
        .args(["--volume", &format!("{}:/kiln:ro", root.display())])
        .args(["--workdir", "/kiln", "--env", "CARGO_TARGET_DIR=/tmp/target"])
        .args([&image, "cargo", "kani", "--output-format", "terse"])
        // Some proofs replace the accesses to guest memory.
        .args(["-Z", "stubbing"]);
    for package in packages_with_proofs(&root.join("crates"))? {
        command.args(["--package", &package]);
    }
    for name in &options.names {
        command.args(["--harness", name]);
    }
    let output = run_and_copy_output(&mut command)?;
    Ok(check_proofs(&output, &options.names)?)
}

/// Runs a command, prints its standard output, and returns it.
fn run_and_copy_output(command: &mut Command) -> Result<String, Box<dyn Error>> {
    let mut running = command.stdout(Stdio::piped()).spawn()?;
    let stdout = running.stdout.take().ok_or("the program has no output")?;
    let mut output = String::new();
    for line in BufReader::new(stdout).lines() {
        let line = line?;
        println!("{line}");
        output.push_str(&line);
        output.push('\n');
    }
    let status = running.wait()?;
    if status.success() {
        Ok(output)
    } else {
        let command = process::command_line(command);
        Err(ProcessError::Failed { command, status }.into())
    }
}

/// Returns the names of the packages in a directory that have proofs.
pub(crate) fn packages_with_proofs(crates: &Path) -> Result<Vec<String>, Box<dyn Error>> {
    let mut packages = Vec::new();
    for entry in fs::read_dir(crates)? {
        let entry = entry?;
        let sources = entry.path().join("src");
        if sources.is_dir() && has_proofs(&sources)? {
            let name = entry.file_name().into_string();
            packages.push(name.map_err(|name| format!("{} is no package", name.display()))?);
        }
    }
    packages.sort();
    Ok(packages)
}

/// Returns whether a directory or one of its subdirectories contains proofs.
fn has_proofs(directory: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_name() == PROOFS || entry.file_type()?.is_dir() && has_proofs(&entry.path())?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Checks the proofs in the output of a successful run of Kani, which `names` selected. Kani also
/// reports success in these cases:
///
/// - No proof ran, or none for one of several names.
/// - A proof has no cover property, or one that is unreachable. The assumptions of such a proof can
///   be contradictory, so its success means nothing.
fn check_proofs(output: &str, names: &[String]) -> Result<(), String> {
    let proofs = proofs_with_coverage(output);
    if proofs.is_empty() {
        return Err("no proof ran".to_owned());
    }
    let is_unknown = |name: &&String| {
        !proofs
            .iter()
            .any(|(proof, _)| proof.contains(name.as_str()))
    };
    if let Some(name) = names.iter().find(is_unknown) {
        return Err(format!("no proof has `{name}` in its name"));
    }
    let vacuous = proofs.iter().filter(|(_, is_covered)| !is_covered);
    let vacuous: Vec<_> = vacuous.map(|(name, _)| *name).collect();
    if vacuous.is_empty() {
        return Ok(());
    }
    Err(format!(
        "proofs without a reachable cover property: {}",
        vacuous.join(", ")
    ))
}

/// Returns the names of the proofs in the output of Kani, and whether each has cover properties
/// that are all reachable.
fn proofs_with_coverage(output: &str) -> Vec<(&str, bool)> {
    let mut proofs: Vec<(&str, bool)> = Vec::new();
    for line in output.lines() {
        if let Some(name) = line.strip_prefix(NEXT_PROOF) {
            proofs.push((name.trim_end_matches("..."), false));
        } else if let Some((counts, _)) = line.split_once(COVERED)
            && let Some((_, is_covered)) = proofs.last_mut()
        {
            let counts = counts.trim_start_matches([' ', '*']).split_once(" of ");
            *is_covered = counts.is_some_and(|(reached, all)| reached == all && all != "0");
        }
    }
    proofs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proof_without_a_reachable_cover_property_is_vacuous() {
        let output = "\
Checking harness bus::proofs::covered...
VERIFICATION RESULT:
 ** 0 of 1243 failed (13 unreachable)
 ** 2 of 2 cover properties satisfied
VERIFICATION:- SUCCESSFUL
Checking harness bus::proofs::partly_covered...
 ** 1 of 2 cover properties satisfied (1 unreachable)
Checking harness bus::proofs::without_cover_properties...
 ** 0 of 7 failed
Manual Harness Summary:
Complete - 3 successfully verified harnesses, 0 failures, 3 total.
";
        assert_eq!(
            check_proofs(output, &[]).unwrap_err(),
            "proofs without a reachable cover property: bus::proofs::partly_covered, \
             bus::proofs::without_cover_properties"
        );
    }

    #[test]
    fn a_selection_without_proofs_fails() {
        let output = "\
Checking harness bus::proofs::covered...
 ** 2 of 2 cover properties satisfied
Complete - 1 successfully verified harnesses, 0 failures, 1 total.
";
        let check = |output, names: &[&str]| {
            let names: Vec<_> = names.iter().map(ToString::to_string).collect();
            check_proofs(output, &names)
        };
        assert_eq!(check(output, &[]), Ok(()));
        assert_eq!(check(output, &["bus", "covered"]), Ok(()));
        let error = check(output, &["bus", "queue"]).unwrap_err();
        assert_eq!(error, "no proof has `queue` in its name");
        assert_eq!(check("", &[]).unwrap_err(), "no proof ran");
    }

    #[test]
    fn crates_with_proofs_are_found_in_all_subdirectories() {
        let packages = packages_with_proofs(&process::workspace_root().join("crates")).unwrap();
        for package in ["kiln-block", "kiln-memory", "kiln-pci", "kiln-virtio"] {
            assert!(packages.iter().any(|name| name == package), "{packages:?}");
        }
        assert!(!packages.contains(&"xtask".to_owned()));
    }
}
