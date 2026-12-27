//! Children that the `kiln fork` command creates.

use std::io;
use std::path::PathBuf;

use serde_json::Value;

use crate::forkable_parent::{ForkError, GUEST_TIMEOUT, PARENT, Parent};
use crate::vmm::Vmm;
use crate::vsock::CommandServer;

/// The children of one fork, which are killed and removed on drop.
pub(crate) struct ForkChildren<'a> {
    /// The parent.
    parent: &'a Parent<'a>,
    /// The names of the children.
    pub(crate) names: Vec<String>,
}

impl<'a> ForkChildren<'a> {
    /// Forks a VM without other children.
    pub(crate) fn fork(parent: &'a Parent<'a>, count: u32) -> Result<Self, ForkError> {
        // `kiln fork` assigns these names. The value exists before the command runs, so that the
        // children of a failed command are removed too.
        let children = Self {
            parent,
            names: (1..=count)
                .map(|number| format!("{PARENT}-{number}"))
                .collect(),
        };
        parent.kiln("fork", &["--count", &count.to_string(), PARENT])?;
        Ok(children)
    }

    /// Waits until the guest of every child has answered on vsock.
    pub(crate) fn wait_until_answering(&self) -> Result<(), ForkError> {
        for name in &self.names {
            let directory = self.parent.runtime_directory().join("kiln").join(name);
            let server = CommandServer {
                vmm: Vmm::Kiln,
                socket: directory.join("vsock.sock"),
            };
            server
                .wait(GUEST_TIMEOUT)
                .map_err(|source| ForkError::Guest {
                    vm: name.clone(),
                    source,
                })?;
        }
        Ok(())
    }

    /// Returns the directory of a child under `/proc`.
    pub(crate) fn process_directory(&self, name: &str) -> Result<PathBuf, ForkError> {
        let failed = |source| ForkError::Command {
            command: "inspect",
            source,
        };
        let description = self.parent.kiln("inspect", &[name])?;
        let description: Value =
            serde_json::from_slice(&description).map_err(|error| failed(error.into()))?;
        let process = description.pointer("/process/id").and_then(Value::as_u64);
        let process =
            process.ok_or_else(|| failed(io::Error::other("the output contains no process ID")))?;
        Ok(PathBuf::from(format!("/proc/{process}")))
    }
}

impl Drop for ForkChildren<'_> {
    fn drop(&mut self) {
        let mut arguments = vec!["--force"];
        arguments.extend(self.names.iter().map(String::as_str));
        if let Err(error) = self.parent.kiln("rm", &arguments) {
            eprintln!("cannot remove the children of a fork: {error}");
        }
    }
}
