//! `kiln network`: creates networks for a program that forks VMs or adds network cards.
//!
//! A network of the backend `automatic` or `user` exists as long as its files are open. The process
//! of a VM is confined and cannot create one, so the client creates it. This command contains the
//! implementation, so that the SDKs do not each need their own one.

use std::io::{self, Write};
use std::num::NonZero;
use std::os::fd::{AsFd, OwnedFd};

use clap::{Args, Subcommand};
use kiln_api::NewNetwork;
use kiln_error_codes::ErrorCode;
use kiln_spec::{NetworkBackend, NetworkSpec};
use kiln_unix_socket::{MAX_PASSED_FILES, send_with_files};
use kiln_vmm::start_user_network;

use crate::Error;
use crate::background::{create_network, user_network};
use crate::failure::{Failure, host_failure};

/// The arguments of `kiln network`.
#[derive(Debug, Args)]
#[command(after_help = "\
Example:
  kiln network create '{\"backend\": \"automatic\"}'

These commands are for programs. `kiln run --net` creates a network by itself.")]
pub(crate) struct Networks {
    /// The subcommand.
    #[command(subcommand)]
    command: Command,
}

/// The subcommands of `kiln network`.
#[derive(Debug, Subcommand)]
enum Command {
    /// Create networks for a program, and pass it their files.
    Create(CreateNetworks),
}

/// The arguments of `kiln network create`.
#[derive(Debug, Args)]
#[command(after_help = "\
Example:
  kiln network create --count 2 '{\"backend\": \"automatic\"}'

The SDKs use this command to create the networks of the children of a fork. `kiln fork` and `kiln
device add` create networks themselves.

Standard output must be a Unix stream socket. The command writes one line with a JSON array to it,
which has a `NewNetwork` document of the API for each network. The open files are attached to the
first byte (SCM_RIGHTS). The value of `fd` in the documents is the index of the file.

A network has no name. It exists until all of its files are closed.")]
struct CreateNetworks {
    /// Number of networks.
    #[arg(long, value_name = "NUMBER", default_value = "1")]
    count: NonZero<u8>,
    /// Network card as JSON, as in the spec of a VM. Its backend is `automatic` or `user`.
    #[arg(value_name = "CARD", value_parser = parse_card)]
    card: Box<NetworkSpec>,
}

impl Networks {
    /// Runs the subcommand.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let Command::Create(create) = &self.command;
        create.run(output)
    }
}

impl CreateNetworks {
    /// Creates the networks, and sends them over standard output.
    fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let mut networks = NetworksToPass::default();
        let mut files = Vec::new();
        for _ in 0..self.count.get() {
            networks.create(&self.card, &mut files)?;
        }
        let count = files.len();
        if count > MAX_PASSED_FILES {
            return Err(Error::Failure(Failure {
                code: ErrorCode::InvalidValue,
                detail: format!(
                    "{} networks have {count} files, and a message can contain {MAX_PASSED_FILES}",
                    self.count
                ),
                fix: Some("run the command several times with a smaller `--count`".to_owned()),
            }));
        }
        let line = networks.line()?;
        let files: Vec<_> = files.iter().map(AsFd::as_fd).collect();
        let sent = send_with_files(io::stdout(), &line, &files)
            .map_err(|error| host_failure("to pass files over standard output", &error))?;
        output.write_all(line.get(sent..).unwrap_or_default())?;
        output.flush()?;
        Ok(())
    }
}

/// Parses a network card.
pub(crate) fn parse_card(text: &str) -> Result<Box<NetworkSpec>, String> {
    let card: NetworkSpec = serde_json::from_str(text)
        .map_err(|error| format!("expected JSON such as `{{\"backend\": \"user\"}}`: {error}"))?;
    match card.backend {
        NetworkBackend::Automatic | NetworkBackend::User => Ok(Box::new(card)),
        NetworkBackend::Tap => {
            Err("only networks with the backend `automatic` or `user` can be created".to_owned())
        }
    }
}

/// New networks for another process.
#[derive(Debug, Default)]
pub(crate) struct NetworksToPass {
    /// The networks. They refer to their files by index.
    documents: Vec<NewNetwork>,
}

impl NetworksToPass {
    /// Creates a network for a card, and appends its files to `files`: the device, its other queues
    /// and the owner of the packet rules, in this order.
    pub(crate) fn create(
        &mut self,
        card: &NetworkSpec,
        files: &mut Vec<OwnedFd>,
    ) -> Result<(), Failure> {
        let id = card.id.as_deref().unwrap_or("net0");
        let network = match card.backend {
            NetworkBackend::User => user_network(id, start_user_network(&card.ports), &card.ports)?,
            NetworkBackend::Automatic | NetworkBackend::Tap => create_network(id, card)?,
        };
        self.documents.push(network.with_indices(files));
        Ok(())
    }

    /// Returns whether there are no networks.
    pub(crate) const fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    /// Returns the line with the documents.
    pub(crate) fn line(&self) -> Result<Vec<u8>, Failure> {
        let mut line = serde_json::to_vec(&self.documents).map_err(|error| Failure {
            code: ErrorCode::Internal,
            detail: format!("cannot serialise the networks: {error}"),
            fix: None,
        })?;
        line.push(b'\n');
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_network_that_kiln_creates_is_accepted() {
        let card = parse_card(r#"{"backend": "automatic", "queues": 2}"#).unwrap();
        assert_eq!(card.queues, 2);
        parse_card(r#"{"backend": "user", "ports": ["8080:80"]}"#).unwrap();
        for wrong in [r#"{"tap": "tap0"}"#, r#"{"backend": "other"}"#, "{", ""] {
            parse_card(wrong).unwrap_err();
        }
        let error = parse_card("tap0").unwrap_err();
        assert!(error.starts_with("expected JSON such as"), "{error}");
    }
}
