//! Hosts with VMs that a client reaches over SSH.
//!
//! [`HostList::of_user`] reads the hosts that the user has added. A [`Host`] lists its VMs, reports
//! its resources, and returns a client of the API of one VM:
//!
//! ```no_run
//! use kiln_ssh_hosts::HostList;
//!
//! for host in HostList::of_user()?.hosts() {
//!     for vm in host.vms()?.vms {
//!         let client = host.client(&vm.name);
//!         println!("{}/{}: {:?}", host.name(), vm.name, client.vm(&vm.name)?.cpu);
//!     }
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! The crate starts the `ssh` program of the user, so the configuration, the keys, the agent, the
//! jump hosts and the known hosts of the user apply. The other host only needs the `kiln` program.
//! No function prints anything or ends the process.
//!
//! A host can be compromised. The size of its answers is limited, and all waits of an
//! [unattended](Attendance::Unattended) host have a time limit. Texts from a host can contain
//! control characters, so a program must escape them before it prints them.
#![forbid(unsafe_code)]

mod connection;
mod connection_sharing;
mod destination;
mod error;
mod host;
mod host_list;
mod host_output;
mod host_status;
mod remote_command;
mod ssh_process;
mod ssh_program;

pub use connection::RELAY_READY;
pub use destination::{Destination, InvalidDestination};
pub use error::HostError;
pub use host::{Attendance, Host, VmsOfHost};
pub use host_list::{HostList, HostListError, configuration_directory};
pub use host_output::HostOutput;
pub use host_status::{CpuStatus, HostStatus, MemoryStatus, VmCounts};
pub use ssh_process::end_connections;
pub use ssh_program::{SshProgram, StandardFiles};

#[cfg(test)]
mod tests;
