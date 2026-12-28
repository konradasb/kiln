//! The external programs that the tasks use, and how to install them.
//!
//! Without this list, a missing program appears as a command that does not start, one program at a
//! time, and often after minutes of work.

mod homebrew;

use std::collections::BTreeSet;
use std::env;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use thiserror::Error;

use crate::process;

/// The error of the check for tools.
#[derive(Debug, Error)]
#[error("missing or old tools: {}. Run `cargo xtask doctor` for the installation commands", .0.join(", "))]
pub(crate) struct MissingTools(Vec<&'static str>);

/// What a tool is necessary for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Purpose {
    /// `cargo xtask check`, and the build of the tests.
    Check,
    /// Another task, with the text for the report.
    Other(&'static str),
}

/// An external program.
struct Tool {
    /// The name in the report.
    name: &'static str,
    /// The environment variable with another program for the same purpose. `.cargo/config.toml`
    /// contains the defaults.
    variable: Option<&'static str>,
    /// The command that prints the version. It runs in the workspace root.
    version_command: &'static [&'static str],
    /// The oldest suitable version.
    minimum: Option<Version>,
    /// What the tool is necessary for.
    purpose: Purpose,
    /// The formula of Homebrew, if Homebrew may install the program outside of `PATH`.
    formula: Option<&'static str>,
    /// The installation on a Mac.
    on_macos: &'static str,
    /// The installation on Debian and Ubuntu, or the page with the instructions.
    on_linux: &'static str,
}

/// The major and the minor version.
type Version = (u32, u32);

/// The result of the search for a tool.
#[derive(Debug, Eq, PartialEq)]
enum Finding {
    /// The tool is suitable. The text is its version.
    Suitable(String),
    /// The tool is too old. The text is its version.
    Old(String),
    /// The tool does not start.
    Missing,
    /// Homebrew has installed the tool in this directory, which is not in `PATH`.
    OutsidePath(PathBuf),
}

/// Docker is necessary for all checks only where the Go tests for Linux need a container.
const DOCKER_PURPOSE: Purpose = if cfg!(target_os = "linux") {
    Purpose::Other("the test guest, proofs and releases")
} else {
    Purpose::Check
};

/// On a Mac, these tools also compile the C code of the fuzz targets for Linux.
const ZIG_PURPOSE: Purpose = if cfg!(target_os = "linux") {
    Purpose::Other("releases")
} else {
    Purpose::Check
};

/// The tools, in the order of the report. `rustup` installs the Rust toolchain itself.
const TOOLS: &[Tool] = &[
    Tool {
        name: "clang",
        variable: Some("CC_x86_64_unknown_linux_musl"),
        version_command: &["clang", "--version"],
        minimum: None,
        purpose: Purpose::Check,
        formula: None,
        on_macos: "xcode-select --install",
        on_linux: "apt install clang",
    },
    Tool {
        name: "llvm-ar",
        variable: Some("AR_x86_64_unknown_linux_musl"),
        version_command: &["llvm-ar", "--version"],
        minimum: None,
        purpose: Purpose::Check,
        formula: Some("llvm"),
        on_macos: "brew install llvm, and add $(brew --prefix llvm)/bin to PATH",
        on_linux: "apt install llvm",
    },
    Tool {
        name: "cargo-deny",
        variable: None,
        version_command: &["cargo-deny", "--version"],
        minimum: None,
        purpose: Purpose::Check,
        formula: None,
        on_macos: "brew install cargo-deny",
        on_linux: "cargo install --locked cargo-deny",
    },
    Tool {
        name: "Go",
        variable: None,
        // In a module, this is the version that compiles it. Since 1.21, Go downloads the toolchain
        // that `go.mod` requires, unless `GOTOOLCHAIN` forbids it.
        version_command: &["go", "-C", "sdk/go", "version"],
        minimum: Some((1, 25)),
        purpose: Purpose::Check,
        formula: None,
        on_macos: "brew install go",
        on_linux: "https://go.dev/doc/install",
    },
    Tool {
        name: "uv",
        variable: None,
        version_command: &["uv", "--version"],
        minimum: None,
        purpose: Purpose::Check,
        formula: None,
        on_macos: "brew install uv",
        on_linux: "https://docs.astral.sh/uv/getting-started/installation/",
    },
    Tool {
        name: "Node.js",
        variable: None,
        version_command: &["node", "--version"],
        minimum: Some((22, 13)),
        purpose: Purpose::Check,
        formula: Some("node"),
        on_macos: "brew install node@22",
        on_linux: "https://nodejs.org/en/download",
    },
    Tool {
        name: "Docker",
        variable: None,
        version_command: &["docker", "--version"],
        minimum: None,
        purpose: DOCKER_PURPOSE,
        formula: None,
        on_macos: "https://docs.docker.com/desktop/",
        on_linux: "https://docs.docker.com/engine/install/",
    },
    Tool {
        name: "cargo-zigbuild",
        variable: None,
        version_command: &["cargo-zigbuild", "--version"],
        minimum: None,
        purpose: ZIG_PURPOSE,
        formula: None,
        on_macos: "brew install cargo-zigbuild",
        on_linux: "cargo install --locked cargo-zigbuild",
    },
    Tool {
        name: "zig",
        variable: None,
        version_command: &["zig", "version"],
        minimum: None,
        purpose: ZIG_PURPOSE,
        formula: None,
        on_macos: "brew install zig",
        on_linux: "https://ziglang.org/download/",
    },
    Tool {
        name: "llvm-tools",
        variable: None,
        // rustup installs these programs outside of `PATH`.
        version_command: &[
            "sh",
            "-c",
            r#""$(rustc --print target-libdir)/../bin/llvm-cov" --version"#,
        ],
        minimum: None,
        purpose: Purpose::Other("the test coverage"),
        formula: None,
        on_macos: "rustup component add llvm-tools",
        on_linux: "rustup component add llvm-tools",
    },
    Tool {
        name: "rsync",
        variable: None,
        version_command: &["rsync", "--version"],
        minimum: None,
        purpose: Purpose::Other("lab hosts"),
        formula: None,
        on_macos: "brew install rsync",
        on_linux: "apt install rsync",
    },
];

/// Returns the names of the tools for `cargo xtask check`.
pub(crate) fn required_for_all_checks() -> BTreeSet<&'static str> {
    let required = TOOLS.iter().filter(|tool| tool.purpose == Purpose::Check);
    required.map(|tool| tool.name).collect()
}

/// Fails if one of the tools with these names is missing or too old.
pub(crate) fn require(names: &BTreeSet<&str>) -> Result<(), MissingTools> {
    let required = TOOLS.iter().filter(|tool| names.contains(tool.name));
    let missing: Vec<_> = required
        .filter(|tool| !matches!(tool.find(), Finding::Suitable(_)))
        .map(|tool| tool.name)
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(MissingTools(missing))
    }
}

/// Prints a line for each tool, with the installation of those that are missing or too old. Fails
/// if one of them is necessary for `cargo xtask check`.
pub(crate) fn report() -> Result<(), MissingTools> {
    for tool in TOOLS {
        println!("{}", tool.line(&tool.find()));
    }
    require(&required_for_all_checks())
}

impl Tool {
    /// Searches for the tool, and determines its version.
    fn find(&self) -> Finding {
        let Some((default, arguments)) = self.version_command.split_first() else {
            return Finding::Missing;
        };
        let program = self.variable.and_then(env::var_os);
        let mut command = Command::new(program.unwrap_or_else(|| default.into()));
        command
            .args(arguments)
            .current_dir(process::workspace_root())
            .stdin(Stdio::null());
        match command.output() {
            Ok(output) if output.status.success() => {
                self.judge(&String::from_utf8_lossy(&output.stdout))
            }
            _ => self
                .formula
                .and_then(|formula| homebrew::find(formula, default))
                .map_or(Finding::Missing, Finding::OutsidePath),
        }
    }

    /// Compares the version in the output of the tool with the oldest suitable version.
    fn judge(&self, output: &str) -> Finding {
        let Some((text, version)) = version_in(output) else {
            return Finding::Suitable("unknown version".to_owned());
        };
        if self.minimum.is_some_and(|minimum| version < minimum) {
            Finding::Old(text)
        } else {
            Finding::Suitable(text)
        }
    }

    /// Returns the line of the report.
    fn line(&self, finding: &Finding) -> String {
        let install = if cfg!(target_os = "macos") {
            self.on_macos
        } else {
            self.on_linux
        };
        let name = self.name;
        let purpose = match self.purpose {
            Purpose::Check => String::new(),
            Purpose::Other(purpose) => format!(" (only for {purpose})"),
        };
        match finding {
            Finding::Suitable(version) => format!("ok       {name:<15} {version}"),
            Finding::Old(version) => {
                let (major, minor) = self.minimum.unwrap_or_default();
                format!(
                    "old      {name:<15} {version}, {major}.{minor} is required{purpose}: {install}"
                )
            }
            Finding::Missing => format!("missing  {name:<15} {install}{purpose}"),
            Finding::OutsidePath(directory) => format!(
                "missing  {name:<15} installed, but not in PATH: add {}{purpose}",
                directory.display()
            ),
        }
    }
}

/// Returns the first version in a text, as text and as numbers.
fn version_in(output: &str) -> Option<(String, Version)> {
    output.split_whitespace().find_map(|word| {
        let start = word.find(|letter: char| letter.is_ascii_digit())?;
        let is_part = |letter: char| letter.is_ascii_digit() || letter == '.';
        let text: String = word
            .get(start..)?
            .chars()
            .take_while(|&c| is_part(c))
            .collect();
        let mut numbers = text.split('.');
        let major = numbers.next()?.parse().ok()?;
        let minor = numbers.next()?.parse().ok()?;
        Some((text, (major, minor)))
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn versions_are_found_in_the_output_of_each_tool() {
        for (output, text, version) in [
            ("go version go1.25.5 linux/arm64", "1.25.5", (1, 25)),
            ("v22.14.0\n", "22.14.0", (22, 14)),
            ("GNU ar (GNU Binutils for Debian) 2.44\n", "2.44", (2, 44)),
            ("Apple clang version 21.0.0 (clang-2100)", "21.0.0", (21, 0)),
        ] {
            assert_eq!(version_in(output), Some((text.to_owned(), version)));
        }
        assert_eq!(version_in("no version 7"), None);
    }

    #[test]
    fn an_old_version_is_not_suitable() {
        let node = TOOLS.iter().find(|tool| tool.name == "Node.js").unwrap();
        assert_eq!(node.judge("v20.9.0"), Finding::Old("20.9.0".to_owned()));
        assert_eq!(
            node.judge("v22.13.0"),
            Finding::Suitable("22.13.0".to_owned())
        );
        let line = node.line(&node.judge("v20.9.0"));
        assert!(line.contains("22.13 is required"), "{line}");
    }

    #[test]
    fn go_has_the_version_of_the_go_sdk() {
        let go = TOOLS.iter().find(|tool| tool.name == "Go").unwrap();
        let module = fs::read_to_string(process::workspace_root().join("sdk/go/go.mod")).unwrap();
        let line = module.lines().find(|line| line.starts_with("go ")).unwrap();
        assert_eq!(version_in(line).map(|(_, version)| version), go.minimum);
        let line = go.line(&go.judge("go version go1.24.1 darwin/arm64"));
        assert!(line.contains("1.25 is required"), "{line}");
    }

    #[test]
    fn a_program_outside_path_is_reported_with_its_directory() {
        let archiver = TOOLS.iter().find(|tool| tool.name == "llvm-ar").unwrap();
        let line = archiver.line(&Finding::OutsidePath("/opt/llvm@22/bin".into()));
        let expected = "installed, but not in PATH: add /opt/llvm@22/bin";
        assert!(line.ends_with(expected), "{line}");
    }

    #[test]
    fn a_missing_program_is_reported_with_its_installation() {
        let tool = Tool {
            name: "missing",
            variable: None,
            version_command: &["kiln-program-that-does-not-exist"],
            minimum: None,
            purpose: Purpose::Other("a test"),
            formula: None,
            on_macos: "install it",
            on_linux: "install it",
        };
        let line = tool.line(&tool.find());
        assert_eq!(
            line,
            "missing  missing         install it (only for a test)"
        );
    }
}
