//! Runs all tests of the workspace on a machine with KVM.
//!
//! The tests are cross-compiled, so the machine requires no toolchain. Tests that require KVM have
//! the attribute `#[ignore]`, so a plain `cargo test` skips them. This task runs all tests. CI uses
//! the same build, and runs it on several machines.

use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::architecture::Architecture;
use crate::build;
use crate::earlier_releases;
use crate::environment::{Environment, Files, Job, Program};
use crate::example_tests;
use crate::firmware;
use crate::guest;
use crate::other_vmms;
use crate::process;
use crate::sdk_tests;

/// The directory for the tests, relative to the workspace root. It has a subdirectory for each
/// architecture.
const DIRECTORY: &str = ".lab/tests";

/// Builds the tests, and runs them. `arguments` are passed to each test binary, for example a part
/// of a test name.
pub(crate) fn run(environment: Environment, arguments: Vec<String>) -> Result<(), Box<dyn Error>> {
    environment.check_tests()?;
    let architecture = environment.architecture()?;
    let files = build(architecture)?;
    guest::ensure_current(architecture)?;
    let built = |name| Files::Directory {
        from: files.join(name),
        to: name,
    };
    environment.run(&[Job {
        files: vec![
            built("tests"),
            built("programs"),
            built("vmms"),
            built("firmware"),
            Files::Single {
                from: guest::files(architecture.guest_files()),
                to: "guest",
            },
        ],
        program: Program::PrivilegedScript("lab/test-scripts/run-tests.sh"),
        arguments,
        variables: &[],
        results: &["test-logs"],
    }])
}

/// Builds the tests, and gathers the programs and the firmware that they run. The returned
/// directory has the subdirectories `tests`, `programs`, `vmms` and `firmware`, which can be copied
/// to any machine with KVM.
pub(crate) fn build(architecture: Architecture) -> Result<PathBuf, Box<dyn Error>> {
    let directory = process::workspace_root()
        .join(DIRECTORY)
        .join(architecture.name());
    let (tests, programs) = (directory.join("tests"), directory.join("programs"));
    let messages = compile(architecture)?;
    gather(&test_binaries(&messages), &tests)?;
    gather(&kiln_binary(&messages), &programs)?;
    // The program `kiln` starts it in the guests from container images.
    let agent = build::release(architecture, "kiln-agent")?;
    fs::copy(agent, programs.join("kiln-agent"))?;
    sdk_tests::build(architecture, &tests, &programs)?;
    earlier_releases::install(architecture, &programs.join("earlier-releases"))?;
    example_tests::build(architecture, &tests)?;
    // The tests of the benchmark harness start each VMM.
    let mut vmms = files_in(&other_vmms::fetch(architecture)?)?;
    vmms.push(programs.join("kiln"));
    gather(&vmms, &directory.join("vmms"))?;
    let firmware = files_in(&firmware::fetch(architecture)?)?;
    gather(&firmware, &directory.join("firmware"))?;
    Ok(directory)
}

/// Returns the paths of the entries of a directory.
fn files_in(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = fs::read_dir(directory)?;
    entries.map(|entry| Ok(entry?.path())).collect()
}

/// Compiles all tests except the tests of this package, which apply to the development machine.
/// Returns the JSON messages of Cargo, one per line.
fn compile(architecture: Architecture) -> Result<String, Box<dyn Error>> {
    let mut command = Command::new("cargo");
    command
        .args(["test", "--workspace", "--exclude", "xtask", "--no-run"])
        .args(["--target", architecture.target()])
        .arg("--message-format=json-render-diagnostics")
        .stderr(Stdio::inherit());
    Ok(process::output(&mut command)?)
}

/// Returns the paths of the test binaries in the messages of `cargo test --no-run`.
fn test_binaries(messages: &str) -> Vec<PathBuf> {
    executables(messages, |message| {
        message.pointer("/profile/test") == Some(&Value::Bool(true))
    })
}

/// Returns the path of the program `kiln`, which Cargo builds for the integration tests.
fn kiln_binary(messages: &str) -> Vec<PathBuf> {
    executables(messages, |message| {
        message.pointer("/profile/test") == Some(&Value::Bool(false))
            && message.pointer("/target/name").and_then(Value::as_str) == Some("kiln")
    })
}

/// Returns the paths of the executables in the messages that match a condition.
fn executables(messages: &str, is_wanted: impl Fn(&Value) -> bool) -> Vec<PathBuf> {
    messages
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(is_wanted)
        .filter_map(|message| message.get("executable")?.as_str().map(PathBuf::from))
        .collect()
}

/// Copies files into a directory, and removes all other files from it.
pub(crate) fn gather(binaries: &[PathBuf], directory: &Path) -> Result<(), Box<dyn Error>> {
    if directory.exists() {
        fs::remove_dir_all(directory)?;
    }
    fs::create_dir_all(directory)?;
    for binary in binaries {
        let name = binary.file_name().ok_or("a test binary has no name")?;
        fs::copy(binary, directory.join(name))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_binaries_are_distinguished_from_the_program() {
        let messages = r#"{"reason":"compiler-artifact","target":{"name":"kiln"},"profile":{"test":true},"executable":"/t/kiln-1"}
{"reason":"compiler-artifact","target":{"name":"kiln"},"profile":{"test":false},"executable":"/t/kiln"}
{"reason":"compiler-artifact","target":{"name":"kiln-test-guest"},"profile":{"test":false},"executable":"/t/kiln-test-guest"}
{"reason":"compiler-artifact","profile":{"test":true},"executable":null}
{"reason":"build-finished","success":true}
not JSON
"#;
        assert_eq!(test_binaries(messages), [PathBuf::from("/t/kiln-1")]);
        assert_eq!(kiln_binary(messages), [PathBuf::from("/t/kiln")]);
    }
}
