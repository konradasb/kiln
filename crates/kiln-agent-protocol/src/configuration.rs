//! The configuration of a guest in which the agent is the init process.
//!
//! Kiln creates an initramfs for each such guest. It contains the agent and this configuration as a
//! file. The kernel command line would be the alternative, but it has a size limit, every process
//! in the guest can read it, and the text of an image could add kernel parameters.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

/// The path of the configuration in the initramfs.
pub const CONFIGURATION_PATH: &str = "/kiln.json";

/// The first of the 256 vsock ports of the host with which the init process reports the exit code
/// of the program. The init process attempts a connection to this port plus the exit code. The host
/// refuses the connection, so the report needs neither a host program nor a buffer.
pub const FIRST_EXIT_PORT: u32 = 0x6b69_0000;

/// The configuration of a guest.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GuestConfiguration {
    /// The program.
    pub program: MainProgram,
    /// When the program starts.
    pub start: Start,
    /// The input of a program that starts immediately. Older agents do not know this field, so the
    /// default is omitted.
    #[serde(default, skip_serializing_if = "ProgramInput::is_closed")]
    pub input: ProgramInput,
    /// The host name.
    pub host_name: String,
    /// The network interface to configure, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<NetworkConfiguration>,
}

/// The program of a guest. The guest shuts down when the program ends.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MainProgram {
    /// The program, as a path or as a name to look up in `PATH`, and its arguments.
    pub command: Vec<String>,
    /// The environment variables.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<String, String>,
    /// The user and the group in the format of an image: `USER` or `USER:GROUP`, each as a name or
    /// a number. The default is root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// The working directory. The default is `/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    /// The number of the signal that requests the end of the program.
    pub stop_signal: u8,
}

/// The time at which the program starts.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Start {
    /// During the boot. The output goes to the serial console.
    Immediately,
    /// After a client has sent [`Request::Attach`](crate::Request::Attach), so that it receives
    /// the complete output.
    WhenAttached,
}

/// The standard input of a program that starts without a client.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgramInput {
    /// The program reads the end of the input immediately.
    #[default]
    Closed,
    /// A pipe, which stays open for clients that attach to the program.
    Pipe,
    /// A terminal, which is also the output. Its size is that of the last client.
    Terminal,
}

impl ProgramInput {
    /// Returns whether the program has no input. `serde` requires a reference.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde passes a reference"
    )]
    fn is_closed(&self) -> bool {
        *self == Self::Closed
    }
}

/// The IPv4 configuration of a network interface.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkConfiguration {
    /// The name of the interface, such as `eth0`.
    pub interface: String,
    /// The address.
    pub address: Ipv4Addr,
    /// The number of bits of the network prefix.
    pub prefix: u8,
    /// The gateway, which is also the DNS server.
    pub gateway: Ipv4Addr,
}

impl GuestConfiguration {
    /// Reads a configuration.
    ///
    /// # Errors
    ///
    /// Fails if the source cannot be read, or is not a valid configuration.
    pub fn read(source: impl Read) -> io::Result<Self> {
        Ok(serde_json::from_reader(source)?)
    }

    /// Returns the content of the file.
    ///
    /// # Errors
    ///
    /// The conversion to JSON has an error type, but does not fail for this type.
    pub fn to_bytes(&self) -> io::Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }
}
