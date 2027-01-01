//! `kiln expose`: access to a VM for clients on the network.

use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Args;
use kiln_confinement::{Confinement, ThreadKind};
use kiln_tls_gateway::{Gateway, HostCredentials, VmPresence};
use rustix::event::{PollFd, PollFlags};

use crate::Error;
use crate::failure::{Failure, host_failure};
use crate::open_file_limit::raise_open_file_limit;
use crate::runtime_directory::RuntimeDirectory;
use crate::signals::{EndSignals, wait};
use crate::vm_at_socket;

/// The arguments of `kiln expose`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln expose web --listen 10.0.0.2:7443 \\
    --certificate host.pem --key host.key --client-authority clients.pem
  kiln expose --socket vm.sock --listen 0.0.0.0:7443 \\
    --certificate host.pem --key host.key --client-authority clients.pem

The command prints the address, and exits when the process of the VM exits. Every client with a
certificate from the client authority has full access to the API, so use an authority that signs
only such clients. docs/remote-access.md describes how to create the files.

On another host, most commands take the URL https://10.0.0.2:7443 in place of the name of the VM.")]
pub(crate) struct Expose {
    /// Name of the VM, a unique prefix of it, or the path of its API socket.
    #[arg(value_name = "VM", required_unless_present = "socket")]
    name: Option<String>,
    /// API socket of `kiln serve` or `kiln jail`, instead of a VM name.
    #[arg(long, value_name = "PATH", conflicts_with = "name")]
    socket: Option<PathBuf>,
    /// Address to listen on. With port 0, the host selects a free port.
    #[arg(long, value_name = "ADDRESS:PORT", value_parser = parse_address)]
    listen: SocketAddr,
    /// Certificate chain of this host, as PEM, starting with the host's own certificate.
    #[arg(long, value_name = "FILE")]
    certificate: PathBuf,
    /// Private key of the host's certificate, as PEM.
    #[arg(long, value_name = "FILE")]
    key: PathBuf,
    /// Certificate of the authority that signs client certificates, as PEM.
    #[arg(long, value_name = "FILE")]
    client_authority: PathBuf,
}

/// Parses the address to listen on.
fn parse_address(text: &str) -> Result<SocketAddr, &'static str> {
    text.parse()
        .map_err(|_| "expected an IP address and a port, such as `10.0.0.2:7443` or `[::]:7443`")
}

impl Expose {
    /// Serves clients until the VM process ends or a signal arrives.
    pub(crate) fn run(self, output: &mut dyn Write) -> Result<(), Error> {
        let socket = match (self.socket, self.name) {
            (Some(socket), _) => socket,
            (None, Some(path)) if vm_at_socket::is_path(&path) => path.into(),
            (None, name) => {
                let vm = RuntimeDirectory::of_user().find(&name.unwrap_or_default())?;
                vm.api_socket()
            }
        };
        let credentials = HostCredentials {
            certificate: self.certificate,
            key: self.key,
            client_authority: self.client_authority,
        };
        let signals =
            EndSignals::block().map_err(|error| host_failure("to receive signals", &error))?;
        // Each client needs two open files, and macOS permits only 256 at first.
        raise_open_file_limit();
        let gateway = Gateway::open(self.listen, &credentials, &socket);
        let mut gateway = gateway.map_err(Failure::from)?;
        let address = gateway.address()?;
        // From here on, this process receives data from untrusted clients.
        let confined = Confinement::new(ThreadKind::Gateway)
            .and_then(|rules| rules.allow_host_socket(&socket))
            .and_then(|rules| rules.apply());
        confined.map_err(|error| host_failure("to confine a thread", &error.into()))?;
        writeln!(output, "{address}")?;
        output.flush()?;
        while gateway.serve() == VmPresence::Present && signals.next().is_none() {
            let mut files: Vec<_> = gateway.files().collect();
            files.push(PollFd::new(&signals, PollFlags::IN));
            wait(&mut files, gateway.timeout())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_has_an_ip_address_and_a_port() {
        for text in ["10.0.0.2:7443", "[::]:0"] {
            assert_eq!(parse_address(text).unwrap().to_string(), text);
        }
        for wrong in ["127.0.0.1", "localhost:80", ":7443"] {
            assert!(parse_address(wrong).unwrap_err().contains("such as"));
        }
    }
}
