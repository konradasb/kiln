//! The programs that check code.

use std::process::{Command, Output};

use super::proof_declarations;
use crate::node_package;
use crate::process;

/// The Python package, relative to the workspace root.
const PYTHON_PACKAGE: &str = "sdk/python";

/// The example that uses the Python SDK, relative to the workspace root.
const PYTHON_EXAMPLE: &str = "examples/code-sandbox";

/// The example that uses the TypeScript SDK, relative to the workspace root.
const TYPESCRIPT_EXAMPLE: &str = "examples/function-service";

/// A program that checks code.
#[derive(Clone, Copy)]
pub(super) enum Tool {
    /// Cargo.
    Cargo {
        /// The target directory, under `target/`.
        directory: &'static str,
    },
    /// `cargo fmt`. It ignores comments, so the check also measures their width.
    CargoFormat,
    /// Cargo, with the configuration `fuzzing`, as in a build of the fuzz targets.
    CargoFuzzing,
    /// Cargo, with the configuration `loom`, as in a build of the concurrency models.
    CargoLoom,
    /// Cargo, with the configuration `kani` and its declarations, as in a run of the proofs.
    CargoProofs,
    /// Go, for the package in `sdk/go`.
    Go {
        /// The target operating system, if it differs from the current one.
        system: Option<&'static str>,
    },
    /// `go test` for Linux, which runs each test binary in a container.
    #[cfg(not(target_os = "linux"))]
    GoTestInContainer,
    /// uv, for the package in `sdk/python`. It installs the tools from the lock file of the
    /// package.
    Uv,
    /// Like `Uv`, for the example that uses the package.
    UvExample,
    /// npm, for the package in `sdk/typescript`. It runs the scripts in `package.json`.
    Npm,
    /// Like `Npm`, for the example that uses the package and its tools.
    NpmExample,
    /// Like `Npm`, with the tools for the reference documentation.
    NpmReference,
    /// npm, for the website in `site`.
    NpmSite,
    /// The formatter of Go. It always succeeds, and lists the files with incorrect formatting.
    Gofmt,
}

impl Tool {
    /// Returns the command without the arguments of the check.
    pub(super) fn command(self) -> Command {
        match self {
            Self::Cargo { directory } => cargo("cargo", directory, "--deny warnings"),
            Self::CargoFormat => {
                let mut command = Command::new("cargo");
                command.arg("fmt");
                command
            }
            Self::CargoFuzzing => {
                // On another system, zig compiles the parts in C for glibc.
                let program = if cfg!(target_os = "linux") {
                    "cargo"
                } else {
                    "cargo-zigbuild"
                };
                cargo(program, "check/fuzz", "--cfg fuzzing --deny warnings")
            }
            Self::CargoLoom => cargo("cargo", "check/loom", "--cfg loom --deny warnings"),
            Self::CargoProofs => {
                // Only Kani calls the proofs and the functions that they use as replacements.
                let paths = proof_declarations::flags();
                let flags = format!("{paths} --deny warnings --allow dead_code");
                let mut command = cargo("cargo", "check/proofs", &flags);
                command.env("RUSTC_WORKSPACE_WRAPPER", proof_declarations::compiler());
                command
            }
            Self::Go { system } => {
                let mut command = Command::new("go");
                command.envs(system.map(|system| ("GOOS", system)));
                command
            }
            #[cfg(not(target_os = "linux"))]
            Self::GoTestInContainer => {
                let runner = process::workspace_root().join("lab/test-scripts/run-in-container.sh");
                let mut command = Command::new("go");
                command
                    .env("GOOS", "linux")
                    .args(["-C", "sdk/go", "test", "-count=1", "-exec"])
                    .arg(runner);
                command
            }
            Self::Uv => uv(),
            Self::UvExample => uv_in(PYTHON_EXAMPLE),
            Self::Npm | Self::NpmReference => npm(node_package::PACKAGE_DIRECTORY),
            Self::NpmExample => npm(TYPESCRIPT_EXAMPLE),
            Self::NpmSite => npm(node_package::SITE_DIRECTORY),
            Self::Gofmt => Command::new("gofmt"),
        }
    }

    /// Returns whether the check has passed.
    pub(super) fn has_passed(self, output: &Output) -> bool {
        let is_silent = output.stdout.is_empty();
        output.status.success() && (is_silent || !matches!(self, Self::Gofmt))
    }
}

/// Returns the command that runs Cargo, or a program with the same interface, with these flags for
/// the compiler. The directory of the results is relative to `target`.
fn cargo(program: &str, directory: &str, flags: &str) -> Command {
    let directory = process::workspace_root().join("target").join(directory);
    let mut command = Command::new(program);
    command
        .env("CARGO_TARGET_DIR", directory)
        .env("RUSTFLAGS", flags)
        .env("RUSTDOCFLAGS", "--deny warnings")
        // cargo-deny clones a public database over HTTPS. The Git configuration of the user may
        // replace HTTPS with SSH, which requires credentials.
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    // Most crates are empty on other systems, so Cargo warns about each of their dependencies. The
    // flags turn the warnings of the compiler into errors, which this setting does not hide.
    if !cfg!(target_os = "linux") {
        command.env("CARGO_BUILD_WARNINGS", "allow");
    }
    command
}

/// Returns the command that runs a program with the Python package and its tools, in the directory
/// of the package.
pub(crate) fn uv() -> Command {
    uv_in(PYTHON_PACKAGE)
}

/// Returns the command that runs a program with the Python package and its tools, in a directory
/// relative to the workspace root.
fn uv_in(directory: &str) -> Command {
    // The environment must not be in `target`. The cache of CI preserves only the files of Cargo in
    // this directory, so the environment would be incomplete in the next run, and uv would use the
    // system Python.
    let environment = process::workspace_root().join(".lab/check-python");
    let mut command = Command::new("uv");
    command
        .args(["run", "--locked", "--project"])
        .arg(process::workspace_root().join(PYTHON_PACKAGE))
        .args(["--directory", directory])
        .env("UV_PROJECT_ENVIRONMENT", environment);
    command
}

/// Returns the command that runs npm for a package, whose directory is relative to the workspace
/// root.
fn npm(directory: &str) -> Command {
    let mut command = Command::new("npm");
    command.args(["--prefix", directory]);
    command
}
