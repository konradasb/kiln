//! `kiln host`: the hosts that this host manages over SSH.

mod list;
#[cfg(target_os = "linux")]
mod status;

use std::io::Write;

use clap::{Args, Subcommand};
use kiln_ssh_hosts::{Destination, HostList};

use crate::Error;
use crate::failure::Failure;
pub(crate) use list::HostProblem;
use list::List;
#[cfg(target_os = "linux")]
use status::Status;

/// The arguments of `kiln host`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln host add fra1 root@10.0.0.2
  kiln host ls
  kiln ps --all-hosts
  kiln exec fra1/web -- uptime             # a VM of the host
  kiln --host fra1 run --detach alpine     # any command, executed on the host
  kiln host rm fra1

A host is a server on which `kiln` is installed, and which `ssh` can reach. Kiln starts the `ssh`
program, so your SSH configuration, keys and known hosts apply. Nothing else has to run on the host.
docs/ssh-hosts.md describes the details.")]
pub(crate) struct Hosts {
    /// The subcommand.
    #[command(subcommand)]
    command: Command,
}

/// The subcommands of `kiln host`.
#[derive(Debug, Subcommand)]
enum Command {
    /// Add a host.
    Add(Add),
    /// List the hosts, with their free resources.
    #[command(name = "ls")]
    List(List),
    /// Remove hosts from the list. Their VMs keep running.
    #[command(name = "rm")]
    Remove(Remove),
    /// Print the version of Kiln and the free resources of this host as JSON.
    #[cfg(target_os = "linux")]
    Status(Status),
}

/// The arguments of `kiln host add`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln host add fra1 root@10.0.0.2
  kiln host add fra2 ssh://admin@fra2.example:2222
  kiln host add lab lab                    # a host in ~/.ssh/config

The command does not connect to the host. `kiln host ls` shows whether the host is reachable.
VMs belong to a user, so the user in DESTINATION determines which VMs the commands manage.")]
struct Add {
    /// Name for the host in other commands.
    #[arg(value_name = "NAME")]
    name: String,
    /// Destination for `ssh`.
    #[arg(
        value_name = "DESTINATION",
        help = "Destination as for `ssh`: [USER@]ADDRESS, ssh://[USER@]ADDRESS[:PORT], or a host in \
                the configuration of `ssh`"
    )]
    destination: Destination,
}

/// The arguments of `kiln host rm`.
#[derive(Debug, Args)]
#[command(after_help = "Example:\n  kiln host rm fra1 fra2")]
struct Remove {
    /// Names of the hosts.
    #[arg(value_name = "HOST", required = true)]
    names: Vec<String>,
}

impl Hosts {
    /// Runs the subcommand.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        match &self.command {
            Command::Add(add) => {
                let mut hosts = HostList::of_user().map_err(Failure::from)?;
                let added = hosts.add(&add.name, add.destination.clone());
                Ok(added.map_err(Failure::from)?)
            }
            Command::List(list) => list.run(output),
            Command::Remove(remove) => {
                let mut hosts = HostList::of_user().map_err(Failure::from)?;
                Ok(hosts.remove(&remove.names).map_err(Failure::from)?)
            }
            #[cfg(target_os = "linux")]
            Command::Status(status) => status.run(output),
        }
    }
}
