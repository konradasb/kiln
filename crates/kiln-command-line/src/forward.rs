//! `kiln forward`: TCP ports of this host that lead to servers in a guest.

mod forwarded_client;

use std::io::{ErrorKind, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use clap::Args;
use kiln_error_codes::ErrorCode;
use kiln_sdk::{AgentError, GuestAgent};
use rustix::event::{PollFd, PollFlags};

use crate::Error;
use crate::diagnostics::tell;
use crate::failure::{Failure, host_failure};
use crate::named_vm::NamedVm;
use crate::signals::{EndSignals, wait};

/// The interval between two checks whether the VM has stopped. New clients do not delay them.
const CHECK_INTERVAL: Duration = Duration::from_secs(2);

/// The maximum number of simultaneous connections. The guest agent has the same limit.
const MAX_CONNECTIONS: usize = 256;

/// The pause after a failure to accept a client.
const PAUSE: Duration = Duration::from_millis(100);

/// The arguments of `kiln forward`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln forward web 8080                        # localhost:8080 leads to port 8080 of the guest
  kiln forward web 8080:80 5432                # several ports
  kiln forward web 0:80                        # a free port of the host
  kiln forward https://10.0.0.2:7443 8080:80   # a remote VM, exposed by `kiln expose`

The command prints each address, and runs until the VM stops or Ctrl-C. It listens only on 127.0.0.1.

The guest needs no network card. It must run `kiln-agent`, and the VM needs a vsock device
(`--vsock cid=3`). The servers can listen on the loopback address of the guest, whose interface `lo`
must be up.")]
pub(crate) struct Forward {
    /// Time to wait for the guest agent, and in each connection for the server, in seconds.
    #[arg(long, value_name = "SECONDS", default_value_t = 10)]
    wait: u32,
    /// Name of the VM, a unique prefix of it, its URL, or the path of its API socket.
    #[arg(value_name = "VM")]
    name: String,
    /// Port of this host and port of the guest. The default for the host is the same port.
    #[arg(value_name = "[HOST_PORT:]GUEST_PORT", required = true, value_parser = parse_ports)]
    ports: Vec<ForwardedPort>,
}

/// A port of this host, and the port of the guest to which it leads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ForwardedPort {
    /// The port of this host, or 0 for a free one.
    host: u16,
    /// The port of the guest.
    guest: u16,
}

/// Parses `8080` or `8080:80`.
fn parse_ports(text: &str) -> Result<ForwardedPort, String> {
    let parse = |port: &str| port.parse::<u16>().ok();
    let ports = match text.split_once(':') {
        Some((host, guest)) => parse(host).zip(parse(guest)),
        None => parse(text).map(|port| (port, port)),
    };
    match ports {
        Some((host, guest)) if guest != 0 => Ok(ForwardedPort { host, guest }),
        _ => Err("expected `PORT` or `HOST_PORT:GUEST_PORT`, such as `8080:80`".to_owned()),
    }
}

impl Forward {
    /// Forwards connections until the VM stops or a signal arrives.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let vm = NamedVm::find(&self.name)?;
        let agent = vm.agent(Duration::from_secs(self.wait.into()))?;
        // Port 0 is never open, so this only finds out whether the agent supports connections.
        match agent.connect(0) {
            Ok(_) | Err(AgentError::PortClosed { .. }) => {}
            Err(error) => return Err(Failure::from(error).into()),
        }
        let signals =
            EndSignals::block().map_err(|error| host_failure("to receive signals", &error))?;
        let listeners: Result<Vec<_>, _> = self.ports.iter().copied().map(listen).collect();
        let listeners = listeners?;
        for (listener, port) in &listeners {
            writeln!(output, "{} -> {}", listener.local_addr()?, port.guest)?;
        }
        output.flush()?;
        let mut forwarder = Forwarder {
            agent,
            connections: Vec::new(),
        };
        if forwarder.run(&listeners, &signals, || vm.has_stopped())? == End::VmStopped {
            tell(format_args!("`{}` has stopped", vm.label()));
        }
        // The end of this process resets the remaining connections.
        Ok(())
    }
}

/// Listens on a port of the loopback address.
fn listen(port: ForwardedPort) -> Result<(TcpListener, ForwardedPort), Failure> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port.host));
    let listener = listener.and_then(|listener| {
        // A client can leave before `accept`, which must not block then.
        listener.set_nonblocking(true)?;
        Ok(listener)
    });
    let listener = listener.map_err(|error| Failure {
        code: ErrorCode::AddressNotUsable,
        detail: format!("cannot listen on port {} of this host: {error}", port.host),
        fix: Some(format!("choose another port, such as `0:{}`", port.guest)),
    })?;
    Ok((listener, port))
}

/// Why the command ends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum End {
    /// The VM has stopped.
    VmStopped,
    /// A signal has arrived.
    Signal,
}

/// Connects the clients of this host to the guest.
struct Forwarder {
    /// The guest agent.
    agent: GuestAgent,
    /// The threads of the connections.
    connections: Vec<JoinHandle<()>>,
}

impl Forwarder {
    /// Accepts clients until the VM stops or a signal arrives.
    fn run(
        &mut self,
        listeners: &[(TcpListener, ForwardedPort)],
        signals: &EndSignals,
        has_vm_stopped: impl Fn() -> bool,
    ) -> Result<End, Failure> {
        let mut checked = Instant::now();
        while signals.next().is_none() {
            let sources = listeners.iter().map(|(listener, _)| listener);
            let mut files: Vec<_> = sources
                .map(|file| PollFd::new(file, PollFlags::IN))
                .collect();
            files.push(PollFd::new(signals, PollFlags::IN));
            wait(
                &mut files,
                Some(CHECK_INTERVAL.saturating_sub(checked.elapsed())),
            )?;
            if checked.elapsed() >= CHECK_INTERVAL {
                if has_vm_stopped() {
                    return Ok(End::VmStopped);
                }
                checked = Instant::now();
            }
            for (listener, port) in listeners {
                self.accept(listener, port.guest);
            }
        }
        Ok(End::Signal)
    }

    /// Accepts a client of a listener, if one is waiting. Only one, so that clients which connect
    /// again and again cannot delay the reaction to a signal or to the end of the VM.
    ///
    /// The host can lack open files or memory for another client. The existing connections
    /// continue, and their end makes room for the client, which waits until then.
    fn accept(&mut self, listener: &TcpListener, port: u16) {
        match listener.accept() {
            Ok((client, _)) => self.start(client, port),
            Err(error)
                if [
                    ErrorKind::WouldBlock,
                    ErrorKind::Interrupted,
                    ErrorKind::ConnectionAborted,
                ]
                .contains(&error.kind()) => {}
            Err(error) => {
                log::warn!("cannot accept a client: {error}");
                // The client is still waiting, so the next attempt would follow immediately.
                thread::sleep(PAUSE);
            }
        }
    }

    /// Starts the thread of a client. Without a thread, the client is disconnected.
    fn start(&mut self, client: TcpStream, port: u16) {
        self.connections.retain(|thread| !thread.is_finished());
        if self.connections.len() >= MAX_CONNECTIONS {
            log::warn!("a client was disconnected: there are {MAX_CONNECTIONS} connections");
            return;
        }
        let agent = self.agent.clone();
        let thread = thread::Builder::new().name("kiln-forward".to_owned());
        let thread = thread.spawn(move || {
            if let Err(error) = forwarded_client::serve(&client, &agent, port) {
                let failure = Failure::from(error);
                log::warn!("port {port} of the guest: {}", failure.detail);
            }
        });
        match thread {
            Ok(thread) => self.connections.push(thread),
            Err(error) => log::warn!("a client was disconnected: cannot start a thread: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::UdpSocket;
    use std::os::fd::OwnedFd;
    use std::path::Path;
    use std::sync::mpsc::channel;

    use super::*;

    #[test]
    fn a_failure_to_accept_a_client_does_not_end_the_command() {
        // Linux and macOS refuse to accept connections of such a socket.
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let listener = TcpListener::from(OwnedFd::from(socket));
        let mut forwarder = Forwarder {
            agent: GuestAgent::new(Path::new("/absent")),
            connections: Vec::new(),
        };
        let started = Instant::now();
        forwarder.accept(&listener, 80);
        assert!(started.elapsed() >= PAUSE);
        assert!(forwarder.connections.is_empty());
    }

    #[test]
    fn new_clients_do_not_hide_the_end_of_the_vm() {
        let (listener, port) = listen(ForwardedPort { host: 0, guest: 80 }).unwrap();
        let address = listener.local_addr().unwrap();
        let (end, received) = channel();
        // The signals are blocked only in this thread.
        thread::spawn(move || {
            let signals = EndSignals::block().unwrap();
            let mut forwarder = Forwarder {
                agent: GuestAgent::new(Path::new("/absent")),
                connections: Vec::new(),
            };
            let _ = end.send(forwarder.run(&[(listener, port)], &signals, || true));
        });
        // A health check, for example, connects again and again.
        let started = Instant::now();
        let end = loop {
            let _ = TcpStream::connect(address);
            if let Ok(end) = received.recv_timeout(Duration::from_millis(100)) {
                break end;
            }
            assert!(started.elapsed() < Duration::from_secs(30));
        };
        assert_eq!(end.unwrap(), End::VmStopped);
    }

    #[test]
    fn waiting_clients_do_not_delay_a_signal() {
        let (listener, _) = listen(ForwardedPort { host: 0, guest: 80 }).unwrap();
        let address = listener.local_addr().unwrap();
        let _clients = [(); 2].map(|()| TcpStream::connect(address).unwrap());
        let mut forwarder = Forwarder {
            agent: GuestAgent::new(Path::new("/absent")),
            connections: Vec::new(),
        };
        // On macOS, a client can be connected shortly before the listener has it.
        let wait_for_client = || {
            let mut files = [PollFd::new(&listener, PollFlags::IN)];
            wait(&mut files, Some(Duration::from_secs(10))).unwrap();
        };
        wait_for_client();
        forwarder.accept(&listener, 80);
        assert_eq!(forwarder.connections.len(), 1);
        // The second client waits until `run` has looked for a signal.
        wait_for_client();
        listener.accept().unwrap();
    }

    #[test]
    fn a_port_of_the_guest_is_required() {
        let ports = |host, guest| Ok(ForwardedPort { host, guest });
        assert_eq!(parse_ports("8080"), ports(8080, 8080));
        assert_eq!(parse_ports("8080:80"), ports(8080, 80));
        assert_eq!(parse_ports("0:80"), ports(0, 80));
        for wrong in ["", "0", "80:0", "80:", ":80", "65536", "1:2:3", "http"] {
            parse_ports(wrong).unwrap_err();
        }
    }
}
