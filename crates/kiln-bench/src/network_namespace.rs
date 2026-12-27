//! Network namespace for the benchmarks.
//!
//! The host may also run other services. The namespace isolates the packets of a guest from the
//! interfaces, routes and firewall of the host.

use std::ffi::OsStr;
use std::io;
use std::process::Command;

use thiserror::Error;

/// The name of the namespace.
const NAMESPACE: &str = "kiln";

/// The tap device of the guest.
pub(crate) const TAP: &str = "tap0";

/// The address of the host on the tap device, with the prefix length.
const HOST_ADDRESS: &str = "10.200.0.1/30";

/// The error of an `ip` command.
#[derive(Debug, Error)]
#[error("ip {command}: {source}")]
pub(crate) struct NetworkError {
    /// The arguments of `ip`.
    command: String,
    /// The cause.
    source: io::Error,
}

/// A network namespace with a tap device. Both are removed on drop, when the processes in the
/// namespace must have ended.
#[derive(Debug)]
pub(crate) struct NetworkNamespace {
    /// The name of the namespace.
    name: &'static str,
}

impl NetworkNamespace {
    /// Creates the namespace, which must not exist yet.
    pub(crate) fn create() -> Result<Self, NetworkError> {
        Self::with_name(NAMESPACE)
    }

    /// Creates a namespace with this name, which must not exist yet.
    fn with_name(name: &'static str) -> Result<Self, NetworkError> {
        ip(&["netns", "add", name])?;
        // From here on, a drop removes everything that was created.
        let namespace = Self { name };
        // The VMMs put a virtio header before each packet.
        ip(&["-n", name, "tuntap", "add", TAP, "mode", "tap", "vnet_hdr"])?;
        ip(&["-n", name, "address", "add", HOST_ADDRESS, "dev", TAP])?;
        ip(&["-n", name, "link", "set", "lo", "up"])?;
        ip(&["-n", name, "link", "set", TAP, "up"])?;
        Ok(namespace)
    }

    /// Returns a command that enters the namespace and executes `program`.
    pub(crate) fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut command = Command::new("ip");
        command.args(["netns", "exec", self.name]).arg(program);
        command
    }

    /// Returns `command` with its execution in the namespace. Only the program and the arguments
    /// are preserved.
    pub(crate) fn entering(&self, command: &Command) -> Command {
        let mut entering = self.command(command.get_program());
        entering.args(command.get_args());
        entering
    }
}

impl Drop for NetworkNamespace {
    fn drop(&mut self) {
        if let Err(error) = ip(&["netns", "delete", self.name]) {
            eprintln!("cannot remove the namespace: {error}");
        }
    }
}

/// Runs `ip` with these arguments.
fn ip(arguments: &[&str]) -> Result<(), NetworkError> {
    let failed = |source| NetworkError {
        command: arguments.join(" "),
        source,
    };
    let output = Command::new("ip")
        .args(arguments)
        .output()
        .map_err(failed)?;
    if output.status.success() {
        Ok(())
    } else {
        let reason = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(failed(io::Error::other(reason)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name of its own, because other tests create the default namespace at the same time.
    const NAME: &str = "kiln-bench-test";

    #[test]
    #[ignore = "needs a lab host"]
    fn a_namespace_is_isolated_and_removed_on_drop() {
        let namespace = NetworkNamespace::with_name(NAME).unwrap();
        let output = namespace
            .command("ls")
            .arg("/sys/class/net")
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "lo\ntap0\n");
        assert!(NetworkNamespace::with_name(NAME).is_err());
        drop(namespace);
        drop(NetworkNamespace::with_name(NAME).unwrap());
    }
}
