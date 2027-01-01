//! `kiln fork`: clones a running VM. The children continue from the same moment.

use std::collections::BTreeMap;
use std::io::Write;
use std::num::NonZeroU32;
use std::path::{self, PathBuf};

use clap::Args;
use kiln_error_codes::ErrorCode;
use kiln_spec::InvalidPublishedPort;

use crate::Error;
use crate::background::{BackgroundVm, ChildNames, ChildNetworks, ForkOptions};
use crate::failure::{Failure, host_failure};
use crate::printed_names::PrintedNames;
use crate::vm_at_socket;

/// The maximum number of children for one command. Each child needs a process with several threads,
/// and the command creates the directories of all children first. A mistyped number would otherwise
/// fill the runtime directory, and end the processes of other VMs that need memory.
const MAX_CHILDREN: u32 = 10_000;

/// The arguments of `kiln fork`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln run --detach --name web --set lifecycle.forkable=true -f vm.toml
  kiln fork web                                # web-1
  kiln fork --count 10 web                     # web-2 to web-11
  kiln fork --name red --name blue web
  kiln fork --count 2 --net net0=tap1,tap2 web
  kiln fork --count 2 --net net0=ports=8081:80,8082:80 web

The command prints the names of the children. Each child is an independent VM with its own process,
and continues from the state of the parent. Parent and children share memory copy-on-write, so an
idle child uses little memory. The parent is paused for some milliseconds.

The spec of the parent must have `lifecycle.forkable = true`, and an overlay for each disk that the
guest writes to. Each child gets a new overlay beside the old one, such as `web.overlay.1` for
`web.overlay`, and so does the parent. The old overlay becomes a read-only layer of all their
disks. Do not move or remove it.

Each child gets its own copy of a network that Kiln created, with the same guest addresses.
`kiln inspect` prints the address at which the host reaches the child. The ports of a userspace
network remain with the parent. A child publishes ports only with `--net`.

Children inherit all secrets in memory. Their open network connections are broken. A Linux guest
reseeds its random number generator.")]
pub(crate) struct Fork {
    /// Number of children, at most 10000. Their names are the name of the parent and a number.
    #[arg(short = 'n', long, value_name = "NUMBER", default_value = "1", value_parser = child_count)]
    count: NonZeroU32,
    /// Name of a child. Repeat this option for each child.
    #[arg(long = "name", value_name = "NAME", conflicts_with = "count")]
    names: Vec<String>,
    /// Leave the children paused.
    #[arg(long)]
    paused: bool,
    /// Create temporary overlays in this directory, which are deleted with the children.
    #[arg(long, value_name = "DIRECTORY")]
    temporary_overlays: Option<PathBuf>,
    /// Tap devices for a network card, by its ID: one for each child, separated by commas. Or the
    /// ports that each child publishes over a userspace network, as in
    /// `net0=ports=8081:80,8082:80`. `+` joins the ports of one child. Can be repeated.
    #[arg(long = "net", value_name = "ID=TAP,...|ID=ports=PORTS,...", value_parser = parse_networks)]
    networks: Vec<(String, ChildNetworks)>,
    /// Name of the VM, or a unique prefix of it.
    #[arg(value_name = "VM")]
    name: String,
}

/// Parses the number of children.
fn child_count(text: &str) -> Result<NonZeroU32, String> {
    let count: NonZeroU32 = text
        .parse()
        .map_err(|error| format!("expected a number from 1 to {MAX_CHILDREN}: {error}"))?;
    if count.get() > MAX_CHILDREN {
        return Err(format!(
            "one command creates at most {MAX_CHILDREN} children, because each of them needs a \
             process and memory of the host"
        ));
    }
    Ok(count)
}

/// Parses the networks of the children for a network card: `net0=tap1,tap2` or
/// `net0=ports=8081:80,8082:80`.
fn parse_networks(text: &str) -> Result<(String, ChildNetworks), String> {
    let (id, networks) = text
        .split_once('=')
        .filter(|(id, networks)| !id.is_empty() && !networks.is_empty())
        .ok_or_else(|| {
            "expected the ID of a network card and tap devices or ports, such as `net0=tap1,tap2` \
             or `net0=ports=8081:80,8082:80`"
                .to_owned()
        })?;
    let networks = match networks.strip_prefix("ports=") {
        Some(children) => ChildNetworks::Ports(
            children
                .split(',')
                .map(|ports| ports.split('+').map(str::parse).collect())
                .collect::<Result<_, _>>()
                .map_err(|error: InvalidPublishedPort| error.to_string())?,
        ),
        None => ChildNetworks::Taps(networks.split(',').map(str::to_owned).collect()),
    };
    Ok((id.to_owned(), networks))
}

impl Fork {
    /// Creates the children, and prints their names. A failed child does not affect the others.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let directory = self.temporary_overlays.as_deref().map(path::absolute);
        let directory = directory.transpose();
        let options = ForkOptions {
            names: if self.names.is_empty() {
                ChildNames::Numbered(self.count)
            } else {
                ChildNames::Given(self.names.clone())
            },
            start: !self.paused,
            temporary_overlays: directory
                .map_err(|error| host_failure("to resolve a path", &error))?,
            networks: self.networks()?,
        };
        vm_at_socket::refuse(
            &self.name,
            "fork the VM with an SDK, which creates the disks and the networks of the children",
        )?;
        let children = BackgroundVm::named(&self.name)?.fork(&options)?;
        let mut names = PrintedNames::new(output);
        let mut failures = Vec::new();
        for child in children {
            match child {
                Ok(name) => names.print(&name),
                Err(failure) => failures.push(failure),
            }
        }
        Error::unless_empty(reported(failures))?;
        Ok(names.finish()?)
    }

    /// Returns the networks of the children by the ID of the card. Fails if two flags are for the
    /// same card, because one of them would have no effect.
    fn networks(&self) -> Result<BTreeMap<String, ChildNetworks>, Failure> {
        let mut networks = BTreeMap::new();
        for (id, network) in &self.networks {
            if networks.insert(id.clone(), network.clone()).is_some() {
                return Err(Failure {
                    code: ErrorCode::InvalidValue,
                    detail: format!("two flags `--net` are for the network card `{id}`"),
                    fix: Some(
                        "name the devices or ports of all children in one flag, separated by commas"
                            .to_owned(),
                    ),
                });
            }
        }
        Ok(networks)
    }
}

/// Returns the failures that the user must know: the first one, because the children most likely
/// failed for the same reason, and the last one, which can be that of the VM that remains paused.
fn reported(mut failures: Vec<Failure>) -> Vec<Failure> {
    if failures.len() > 2 {
        failures.drain(1..failures.len() - 1);
    }
    failures.dedup_by(|last, first| last.detail == first.detail);
    failures
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::*;

    #[test]
    fn the_number_of_children_is_limited() {
        assert_eq!(child_count("1").unwrap().get(), 1);
        assert_eq!(child_count("10000").unwrap().get(), MAX_CHILDREN);
        for wrong in ["", "0", "-1", "10001", "4294967295", "4294967296"] {
            let error = child_count(wrong).unwrap_err();
            assert!(error.contains("10000"), "{error}");
        }
    }

    #[test]
    fn the_first_and_the_last_failure_are_reported() {
        let reported = |details: &[&str]| {
            let failures = details.iter().map(|detail| Failure {
                code: ErrorCode::HostExhausted,
                detail: (*detail).to_owned(),
                fix: None,
            });
            let reported = reported(failures.collect()).into_iter();
            reported.map(|failure| failure.detail).collect::<Vec<_>>()
        };
        assert_eq!(reported(&[]), [""; 0]);
        assert_eq!(reported(&["no child"]), ["no child"]);
        assert_eq!(reported(&["no child", "no child"]), ["no child"]);
        let failures = ["no child", "no child", "cannot resume `web`"];
        assert_eq!(reported(&failures), ["no child", "cannot resume `web`"]);
    }

    #[test]
    fn a_network_card_has_one_flag() {
        #[derive(Debug, clap::Parser)]
        struct Arguments {
            #[command(flatten)]
            fork: Fork,
        }
        let networks = |flags: [&str; 2]| {
            let [first, second] = flags;
            let arguments = ["fork", "--net", first, "--net", second, "web"];
            Arguments::try_parse_from(arguments)
                .unwrap()
                .fork
                .networks()
        };
        assert_eq!(networks(["net0=a", "net1=b"]).unwrap().len(), 2);
        let failure = networks(["net0=a", "net0=b"]).unwrap_err();
        assert_eq!(failure.code, ErrorCode::InvalidValue);
        assert!(failure.detail.contains("`net0`"), "{}", failure.detail);
    }

    #[test]
    fn the_networks_of_the_children_are_separated_by_commas() {
        let taps = |names: &[&str]| {
            ChildNetworks::Taps(names.iter().map(|name| (*name).to_owned()).collect())
        };
        let parsed = |text| parse_networks(text).unwrap();
        assert_eq!(parsed("net0=a,b"), ("net0".into(), taps(&["a", "b"])));
        assert_eq!(parsed("net0=a"), ("net0".into(), taps(&["a"])));
        let port = |text: &str| text.parse().unwrap();
        let ports = vec![
            vec![port("8081:80"), port("udp:53:53")],
            vec![port("8082:80")],
        ];
        assert_eq!(
            parsed("net0=ports=8081:80+udp:53:53,8082:80"),
            ("net0".into(), ChildNetworks::Ports(ports))
        );
        for wrong in ["net0", "=a", "net0=", "net0=ports=", "net0=ports=8081:80,"] {
            parse_networks(wrong).unwrap_err();
        }
    }
}
