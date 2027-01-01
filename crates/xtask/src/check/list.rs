//! The list of all checks.

use super::tool::Tool;

/// The target of the lints and the documentation on all development machines. With the target of a
/// Mac, the lints would omit the code for Linux.
pub(super) const TARGET: &str = "x86_64-unknown-linux-musl";

/// The target of the fuzz targets. Parts of a dependency are in C, and Linux needs no
/// cross-compiler for its own architecture.
const FUZZ_TARGET: &str = if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    "aarch64-unknown-linux-gnu"
} else {
    "x86_64-unknown-linux-gnu"
};

/// The example that uses the Go SDK, relative to the workspace root.
const GO_EXAMPLE: &str = "examples/ci-runner";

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

/// The arguments for the concurrency models. On Linux, the target is that of the tests.
#[cfg(target_os = "linux")]
const MODEL_ARGUMENTS: &[&str] = &[
    "test",
    "--quiet",
    "--package",
    "kiln-block",
    "--package",
    "kiln-event-loop",
    "--package",
    "kiln-image",
    "--package",
    "kiln-memory",
    "--package",
    "kiln-rate-limit",
    "--package",
    "kiln-served-image",
    "--package",
    "kiln-vhost-user",
    "--package",
    "kiln-virtio",
    "--package",
    "kiln-vmm",
    "--test",
    "*_model",
    "--target",
    if cfg!(target_arch = "x86_64") {
        TARGET
    } else {
        "aarch64-unknown-linux-musl"
    },
];

/// The arguments for the concurrency models.
#[cfg(not(target_os = "linux"))]
const MODEL_ARGUMENTS: &[&str] = &[
    "test",
    "--quiet",
    "--package",
    "kiln-block",
    "--package",
    "kiln-event-loop",
    "--package",
    "kiln-image",
    "--package",
    "kiln-memory",
    "--package",
    "kiln-rate-limit",
    "--package",
    "kiln-served-image",
    "--package",
    "kiln-vhost-user",
    "--package",
    "kiln-virtio",
    "--package",
    "kiln-vmm",
    "--test",
    "*_model",
];

/// The arguments for the types of the proofs, with all packages that have proofs.
pub(super) const PROOF_ARGUMENTS: &[&str] = &[
    "check",
    "--quiet",
    "--target",
    TARGET,
    "--package",
    "kiln-block",
    "--package",
    "kiln-bus",
    "--package",
    "kiln-direct-io",
    "--package",
    "kiln-memory",
    "--package",
    "kiln-overlay",
    "--package",
    "kiln-pci",
    "--package",
    "kiln-virtio",
];

/// A check, which is a command that fails if it finds a problem.
pub(super) struct Check {
    /// The name in the report.
    pub(super) name: &'static str,
    /// The program.
    pub(super) tool: Tool,
    /// The arguments of the program.
    pub(super) arguments: &'static [&'static str],
}

impl Check {
    /// Returns the names of the external programs that the check needs, as in the report of
    /// `cargo xtask doctor`.
    pub(super) fn required_tools(&self) -> &'static [&'static str] {
        match self.tool {
            // The models and the crates with proofs use no crate with C code.
            Tool::CargoFormat | Tool::CargoLoom | Tool::CargoProofs => &[],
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

/// The checks, in the order they are reported.
pub(super) const CHECKS: &[Check] = &[
    Check {
        name: "format",
        tool: Tool::CargoFormat,
        arguments: &["--all", "--check"],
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
        arguments: MODEL_ARGUMENTS,
    },
    // `cargo xtask prove` also runs them, in a container.
    Check {
        name: "types of the proofs",
        tool: Tool::CargoProofs,
        arguments: PROOF_ARGUMENTS,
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
