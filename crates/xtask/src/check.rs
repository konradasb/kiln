//! The checks that every commit must pass. They run in parallel.
//!
//! Each check that compiles code has its own target directory. With a common directory, the checks
//! would wait for the build lock of Cargo.

mod report;
mod selection;

use std::collections::BTreeSet;
use std::panic::resume_unwind;
use std::process::{Command, Output};
use std::thread;
use std::time::Instant;

use thiserror::Error;

use crate::architecture::Architecture;
use crate::node_package::{self, ToolsError};
use crate::process::{self, ProcessError};
use crate::tools::{self, MissingTools};
use report::Report;
use selection::{all_names, select};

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
    /// The tools of a Node.js package could not be installed.
    #[error(transparent)]
    Tools(#[from] ToolsError),
}

/// A check, which is a command that fails if it finds a problem.
struct Check {
    /// The name in the report.
    name: &'static str,
    /// The program.
    tool: Tool,
    /// The arguments of the program.
    arguments: &'static [&'static str],
}

/// A program that checks code.
#[derive(Clone, Copy)]
enum Tool {
    /// Cargo.
    Cargo {
        /// The target directory, under `target/`.
        directory: &'static str,
    },
    /// Cargo, with the configuration `fuzzing`, as in a build of the fuzz targets.
    CargoFuzzing,
    /// Cargo, with the configuration `loom`, as in a build of the concurrency models.
    CargoLoom,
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

/// The target of the lints and the documentation. Kiln runs only on Linux, so this target applies
/// on all development machines.
const TARGET: &str = "x86_64-unknown-linux-musl";

/// The target of the fuzz targets. Parts of a dependency are in C, and Linux needs no cross-compiler
/// for its own architecture.
const FUZZ_TARGET: &str = if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    "aarch64-unknown-linux-gnu"
} else {
    "x86_64-unknown-linux-gnu"
};

/// The Python package, relative to the workspace root.
const PYTHON_PACKAGE: &str = "sdk/python";

/// The example that uses the Go SDK, relative to the workspace root.
const GO_EXAMPLE: &str = "examples/ci-runner";

/// The example that uses the Python SDK, relative to the workspace root.
const PYTHON_EXAMPLE: &str = "examples/code-sandbox";

/// The example that uses the TypeScript SDK, relative to the workspace root.
const TYPESCRIPT_EXAMPLE: &str = "examples/function-service";

/// The arguments for the tests. On Linux, the target is musl, like for the releases.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const TEST_ARGUMENTS: &[&str] = &[
    "test",
    "--workspace",
    "--quiet",
    "--no-fail-fast",
    "--target",
    TARGET,
];

/// The arguments for the tests. On Linux, the target is musl, like for the releases.
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const TEST_ARGUMENTS: &[&str] = &[
    "test",
    "--workspace",
    "--quiet",
    "--no-fail-fast",
    "--target",
    "aarch64-unknown-linux-musl",
];

/// The arguments for the tests. On this operating system, they do not include the tests that
/// require Linux. `cargo xtask test` runs those.
#[cfg(not(target_os = "linux"))]
const TEST_ARGUMENTS: &[&str] = &["test", "--workspace", "--quiet", "--no-fail-fast"];

/// The checks, in the order they are reported.
const CHECKS: &[Check] = &[
    Check {
        name: "format",
        tool: Tool::Cargo { directory: "check" },
        arguments: &["fmt", "--all", "--check"],
    },
    Check {
        name: "lints",
        tool: Tool::Cargo {
            directory: "check/lints",
        },
        arguments: &["clippy", "--workspace", "--all-targets", "--target", TARGET],
    },
    Check {
        name: "lints, aarch64",
        tool: Tool::Cargo {
            directory: "check/lints-aarch64",
        },
        arguments: &[
            "clippy",
            "--workspace",
            "--features=kiln-sdk/tls",
            "--exclude=xtask",
            "--all-targets",
            "--target",
            "aarch64-unknown-linux-musl",
        ],
    },
    // The fuzz targets use glibc, whose declarations differ from those of musl in some types.
    Check {
        name: "fuzz targets",
        tool: Tool::CargoFuzzing,
        arguments: &[
            "check",
            "--quiet",
            "--package",
            "kiln-fuzz",
            "--target",
            FUZZ_TARGET,
        ],
    },
    // In a build of the workspace, another crate enables the feature `tls`.
    Check {
        name: "SDK without TLS",
        tool: Tool::Cargo {
            directory: "check/sdk",
        },
        arguments: &[
            "check",
            "--quiet",
            "--package",
            "kiln-sdk",
            "--target",
            TARGET,
        ],
    },
    Check {
        name: "tests",
        tool: Tool::Cargo {
            directory: "check/tests",
        },
        arguments: TEST_ARGUMENTS,
    },
    Check {
        name: "concurrency models",
        tool: Tool::CargoLoom,
        arguments: &[
            "test",
            "--quiet",
            "--package",
            "kiln-virtio",
            "--test",
            "notification_model",
        ],
    },
    Check {
        name: "documentation",
        tool: Tool::Cargo {
            directory: "check/documentation",
        },
        arguments: &[
            "doc",
            "--workspace",
            "--no-deps",
            "--document-private-items",
            "--features",
            "kiln-sdk/tls",
            "--target",
            TARGET,
        ],
    },
    Check {
        name: "dependencies",
        tool: Tool::Cargo { directory: "check" },
        arguments: &["deny", "check"],
    },
    Check {
        name: "Go format",
        tool: Tool::Gofmt,
        arguments: &["-l", "sdk/go", GO_EXAMPLE],
    },
    Check {
        name: "Go lints",
        tool: Tool::Go {
            system: Some("linux"),
        },
        arguments: &["-C", "sdk/go", "vet", "./..."],
    },
    // `-count=1` disables the cache. Go does not detect changes of files outside the package, such
    // as the OpenAPI document.
    Check {
        name: "Go tests",
        tool: Tool::Go { system: None },
        arguments: &["-C", "sdk/go", "test", "-count=1", "./..."],
    },
    Check {
        name: "Go example, lints",
        tool: Tool::Go {
            system: Some("linux"),
        },
        arguments: &["-C", GO_EXAMPLE, "vet", "./..."],
    },
    Check {
        name: "Go example, tests",
        tool: Tool::Go { system: None },
        arguments: &["-C", GO_EXAMPLE, "test", "-count=1", "./..."],
    },
    // Some Go tests require Linux. Without this check, only CI would run them.
    #[cfg(not(target_os = "linux"))]
    Check {
        name: "Go tests, Linux",
        tool: Tool::GoTestInContainer,
        arguments: &["./..."],
    },
    Check {
        name: "Python format",
        tool: Tool::Uv,
        arguments: &["ruff", "format", "--check", "--quiet"],
    },
    Check {
        name: "Python lints",
        tool: Tool::Uv,
        arguments: &["ruff", "check", "--quiet"],
    },
    Check {
        name: "Python types",
        tool: Tool::Uv,
        arguments: &["mypy"],
    },
    Check {
        name: "Python tests",
        tool: Tool::Uv,
        arguments: &[
            "python", "-W", "error", "-m", "unittest", "discover", "-s", "tests",
        ],
    },
    Check {
        name: "Python example, format",
        tool: Tool::UvExample,
        arguments: &["ruff", "format", "--check", "--quiet"],
    },
    Check {
        name: "Python example, lints",
        tool: Tool::UvExample,
        arguments: &["ruff", "check", "--quiet"],
    },
    Check {
        name: "Python example, types",
        tool: Tool::UvExample,
        arguments: &["mypy"],
    },
    Check {
        name: "Python example, tests",
        tool: Tool::UvExample,
        arguments: &[
            "python", "-W", "error", "-m", "unittest", "discover", "-s", "tests",
        ],
    },
    // An independent validation of the document from which the SDKs are generated.
    Check {
        name: "OpenAPI document",
        tool: Tool::Uv,
        arguments: &["openapi-spec-validator", "../../docs/openapi.json"],
    },
    // The lock file of the Python package pins this tool too.
    Check {
        name: "workflows",
        tool: Tool::Uv,
        arguments: &[
            "zizmor",
            "--quiet",
            "--offline",
            "--min-severity=medium",
            "../../.github",
        ],
    },
    Check {
        name: "TypeScript lints",
        tool: Tool::Npm,
        arguments: &["run", "--silent", "lint"],
    },
    Check {
        name: "TypeScript tests",
        tool: Tool::Npm,
        arguments: &["run", "--silent", "test"],
    },
    Check {
        name: "TypeScript example, lints",
        tool: Tool::NpmExample,
        arguments: &["run", "--silent", "lint"],
    },
    Check {
        name: "TypeScript example, tests",
        tool: Tool::NpmExample,
        arguments: &["run", "--silent", "test"],
    },
    // The references of the other SDKs have tests in their own language.
    Check {
        name: "TypeScript reference",
        tool: Tool::NpmReference,
        arguments: &["run", "--silent", "reference", "--", "--check"],
    },
    // This also finds broken links in the documentation.
    Check {
        name: "website",
        tool: Tool::NpmSite,
        arguments: &["run", "--silent", "check"],
    },
];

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
        _ => {}
    }
    let mut command = check.tool.command();
    command
        .args(check.arguments)
        .current_dir(process::workspace_root());
    let output = command.output().map_err(|source| ProcessError::Start {
        command: process::command_line(&command),
        source,
    })?;
    Ok(Report {
        name: check.name,
        has_passed: check.tool.has_passed(&output),
        output,
        elapsed: started.elapsed(),
    })
}

/// Returns the command that runs Cargo, or a program with the same interface, with these flags for the
/// compiler. The directory of the results is relative to `target`.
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

/// Returns the command that runs a program with the Python package and its tools, in the directory of
/// the package.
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

impl Check {
    /// Returns the names of the external programs that the check needs, as in the report of
    /// `cargo xtask doctor`.
    fn required_tools(&self) -> &'static [&'static str] {
        match self.tool {
            Tool::Cargo { .. } if self.arguments.starts_with(&["fmt"]) => &[],
            // These models use no crate with C code.
            Tool::CargoLoom => &[],
            Tool::Cargo { .. } if self.arguments.starts_with(&["deny"]) => &["cargo-deny"],
            Tool::Cargo { .. } => &["clang", "llvm-ar"],
            Tool::CargoFuzzing if cfg!(target_os = "linux") => &["clang"],
            Tool::CargoFuzzing => &["cargo-zigbuild", "zig"],
            Tool::Go { .. } | Tool::Gofmt => &["Go"],
            #[cfg(not(target_os = "linux"))]
            Tool::GoTestInContainer => &["Go", "Docker"],
            Tool::Uv | Tool::UvExample => &["uv"],
            Tool::Npm | Tool::NpmExample | Tool::NpmReference | Tool::NpmSite => &["Node.js"],
        }
    }
}

impl Tool {
    /// Returns the command without the arguments of the check.
    fn command(self) -> Command {
        match self {
            Self::Cargo { directory } => cargo("cargo", directory, "--deny warnings"),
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
            Self::Go { system } => {
                let mut command = Command::new("go");
                command.envs(system.map(|system| ("GOOS", system)));
                command
            }
            #[cfg(not(target_os = "linux"))]
            Self::GoTestInContainer => {
                let runner = process::workspace_root().join("lab/run-in-container.sh");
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
    fn has_passed(self, output: &Output) -> bool {
        let is_silent = output.stdout.is_empty();
        output.status.success() && (is_silent || !matches!(self, Self::Gofmt))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checks_need_the_tools_that_doctor_requires() {
        let needed = CHECKS.iter().flat_map(Check::required_tools).copied();
        let needed: BTreeSet<_> = needed.collect();
        assert_eq!(needed, tools::required_for_all_checks());
    }
}
