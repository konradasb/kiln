//! The description of a permanent lab host, in a file that Git ignores.
//!
//! The address and the services of a host are private, and each developer has another one. The
//! repository therefore contains only an example.

use std::error::Error;
use std::fs;
use std::io;
use std::path::PathBuf;

use serde::Deserialize;

use crate::architecture::Architecture;
use crate::process;

/// The description, relative to the workspace root.
const FILE: &str = "lab/host.json";

/// A permanent lab host.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LabHost {
    /// The SSH destination. The user must be root.
    pub(super) destination: String,
    /// The architecture.
    pub(super) architecture: Architecture,
    /// The CPUs for tests, such as `1-3`.
    pub(super) processors: String,
    /// The rules for a host that also has another purpose.
    pub(super) shared: Option<Shared>,
}

/// The rules for a host that also has another purpose. Tests run there at the lowest priority.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Shared {
    /// The memory limit of a script, which includes the page cache, in the format of systemd.
    pub(super) memory_limit: String,
    /// The systemd services that must be active before and after each job.
    pub(super) services: Vec<String>,
}

impl LabHost {
    /// Returns whether the description exists.
    pub(super) fn is_configured() -> bool {
        path().exists()
    }

    /// Reads the description.
    pub(super) fn load() -> Result<Self, Box<dyn Error>> {
        let content = fs::read_to_string(path()).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => {
                format!("`lab` requires {FILE}: copy lab/host.example.json, and adapt it")
            }
            _ => format!("{FILE}: {error}"),
        })?;
        Self::parse(&content)
    }

    /// Parses the content of the file.
    fn parse(content: &str) -> Result<Self, Box<dyn Error>> {
        serde_json::from_str(content).map_err(|error| format!("{FILE}: {error}").into())
    }
}

/// Returns the path of the description.
fn path() -> PathBuf {
    process::workspace_root().join(FILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_is_valid() {
        let example = process::workspace_root().join("lab/host.example.json");
        let host = LabHost::parse(&fs::read_to_string(example).unwrap()).unwrap();
        assert_eq!(host.architecture, Architecture::X86_64);
        assert!(host.shared.is_some());
    }

    #[test]
    fn a_misspelt_rule_is_an_error() {
        let host = r#"{"destination": "root@host", "architecture": "x86_64", "processors": "1",
                       "share": null}"#;
        let error = LabHost::parse(host).unwrap_err().to_string();
        assert!(error.contains("share"), "{error}");
    }
}
