//! Tests of userspace networks, which gvproxy provides.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use std::{env, thread};

use kiln_lab_files::{run_program, wait_until};

use super::{Foreground, Host, refusal};

/// The answer of the servers on the host.
pub(super) const FROM_HOST: &str = "an answer of the host";

/// The answer of the server in the guest.
pub(super) const FROM_GUEST: &str = "an answer of the guest";

/// Returns whether gvproxy is installed, and says so if it is not.
pub(super) fn has_gvproxy() -> bool {
    let path = env::var_os("PATH").unwrap_or_default();
    let is_installed = env::split_paths(&path).any(|place| place.join("gvproxy").is_file());
    if !is_installed {
        eprintln!("skipped: gvproxy is not in PATH, see docs/macos.md");
    }
    is_installed
}

/// Returns the address of this host on its network, or `None` if it has no network.
pub(super) fn address_of_host() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    // This sends nothing, and only selects a route.
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().unwrap() {
        SocketAddr::V4(address) => Some(*address.ip()),
        SocketAddr::V6(_) => None,
    }
}

/// A server for TCP and UDP on the same port of the host.
pub(super) struct Server {
    pub(super) port: u16,
    requests: Arc<AtomicUsize>,
}

impl Server {
    pub(super) fn start(address: Ipv4Addr) -> Self {
        let listener = TcpListener::bind((address, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let datagrams = UdpSocket::bind((address, port)).unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&requests);
        thread::spawn(move || {
            for mut connection in listener.incoming().map_while(Result::ok) {
                count.fetch_add(1, Ordering::Relaxed);
                let _ = writeln!(connection, "{FROM_HOST} over TCP");
            }
        });
        let count = Arc::clone(&requests);
        thread::spawn(move || {
            while let Ok((_, sender)) = datagrams.recv_from(&mut [0; 16]) {
                count.fetch_add(1, Ordering::Relaxed);
                let answer = format!("{FROM_HOST} over UDP\n");
                let _ = datagrams.send_to(answer.as_bytes(), sender);
            }
        });
        Self { port, requests }
    }

    fn requests(&self) -> usize {
        self.requests.load(Ordering::Relaxed)
    }
}

/// Returns a port of the loopback interface that nothing uses.
pub(super) fn unused_port() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.local_addr().unwrap().port()
}

/// Returns what the server at this address sends.
pub(super) fn answer_of(address: Ipv4Addr, port: u16) -> io::Result<String> {
    let mut connection = TcpStream::connect((address, port))?;
    connection.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut answer = String::new();
    connection.read_to_string(&mut answer)?;
    Ok(answer)
}

/// Returns the command for a shell in the guest that sends a request to a server over TCP and UDP.
/// The pipe hides the exit code, and the variable keeps the answer in one line.
pub(super) fn request(address: Ipv4Addr, port: u16) -> String {
    format!(
        "busybox nc -w 2 {address} {port} </dev/null; \
         echo request | busybox nc -u -w 1 {address} {port}"
    )
}

/// Returns the command for a shell in the guest that starts a server on port 80.
pub(super) fn serve() -> String {
    format!("busybox nc -lk -p 80 -e busybox echo {FROM_GUEST} &")
}

#[test]
#[ignore = "needs a Mac with the guest of the lab, and gvproxy"]
fn a_guest_reaches_the_network_but_not_the_loopback_interface_of_the_host() {
    if !has_gvproxy() {
        return;
    }
    let host = Host::new();
    let Some(address) = address_of_host() else {
        eprintln!("skipped: this Mac is not in a network");
        return;
    };
    let public = Server::start(Ipv4Addr::UNSPECIFIED);
    let private = Server::start(Ipv4Addr::LOCALHOST);
    let port = unused_port();
    let card = format!("--net=backend=user,ports={port}:80");
    let shell = "--extra-arguments=init=/bin/sh rw";
    let mut vm = Foreground::start(host.run(&[&card, shell]));
    vm.wait_for("Run /bin/sh as init process");

    vm.enter(&request(address, public.port));
    vm.wait_for(&format!("{FROM_HOST} over TCP"));
    vm.wait_for(&format!("{FROM_HOST} over UDP"));

    // The gateway, the address that gvproxy treats as the host, and the host in its network.
    let gateway = Ipv4Addr::new(198, 18, 0, 1);
    for target in [gateway, Ipv4Addr::new(198, 18, 0, 6), address] {
        vm.enter(&request(target, private.port));
    }
    vm.enter("echo all requests are $(echo sent)");
    vm.wait_for("all requests are sent");
    assert_eq!(private.requests(), 0);
    assert!(answer_of(Ipv4Addr::LOCALHOST, private.port).is_ok());
    assert_eq!(private.requests(), 1);

    // The guest cannot publish ports itself.
    vm.enter("busybox wget -O - http://198.18.0.1/services/forwarder/all");
    vm.wait_for("401 Unauthorized");

    vm.enter(&serve());
    wait_until("the port of the guest is published", || {
        answer_of(Ipv4Addr::LOCALHOST, port).is_ok_and(|answer| answer.contains(FROM_GUEST))
    });
    assert!(answer_of(address, port).is_err());
    vm.enter("busybox poweroff -f");
    let (code, messages) = vm.end();
    assert_eq!((code, messages.as_str()), (Some(0), ""));
    wait_until("the port is free", || {
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
    });
}

#[test]
#[ignore = "needs a Mac with the guest of the lab, and gvproxy"]
fn an_egress_rule_applies_to_a_userspace_network() {
    if !has_gvproxy() {
        return;
    }
    let host = Host::new();
    let Some(address) = address_of_host().filter(Ipv4Addr::is_private) else {
        eprintln!("skipped: this Mac is not in a private network");
        return;
    };
    let server = Server::start(Ipv4Addr::UNSPECIFIED);
    let port = unused_port();
    let card = format!("--net=backend=user,reach=internet,ports={port}:80");
    let mut vm = Foreground::start(host.run(&[&card, "--extra-arguments=init=/bin/sh rw"]));
    vm.wait_for("Run /bin/sh as init process");
    vm.enter(&request(address, server.port));
    vm.enter(&serve());
    // The rule permits the answers to a published port.
    wait_until("the port of the guest is published", || {
        answer_of(Ipv4Addr::LOCALHOST, port).is_ok_and(|answer| answer.contains(FROM_GUEST))
    });
    assert_eq!(server.requests(), 0);
    vm.enter("busybox poweroff -f");
    vm.end();
}

#[test]
#[ignore = "needs a Mac with the guest of the lab, and gvproxy"]
fn a_background_vm_keeps_its_port_across_a_restart() {
    if !has_gvproxy() {
        return;
    }
    let host = Host::new();
    let port = unused_port();
    let card = format!("--net=backend=user,ports={port}:80");
    let server = format!(
        "--extra-arguments=init=/bin/sh -- -c \"{} sleep 1000\"",
        serve()
    );
    let arguments = ["--detach", "--name=web", "--set=lifecycle.hotplug=true"];
    let started = [&arguments[..], &[&card, &server]].concat();
    let started = run_program(&mut host.run(&started)).unwrap();
    assert!(started.status.success(), "{started:?}");
    let is_answered =
        || answer_of(Ipv4Addr::LOCALHOST, port).is_ok_and(|answer| answer.contains(FROM_GUEST));
    wait_until("the guest answers", is_answered);

    // The error of a second VM names the port.
    let message = refusal(&run_program(&mut host.run(&[&card])).unwrap());
    let expected = format!("listen tcp 127.0.0.1:{port}: bind: address already in use");
    assert!(message.contains(&expected), "{message}");
    assert!(!message.contains("has lost a network"), "{message}");

    // The command that adds a card ends before the network does.
    let added = unused_port();
    let card = format!("--net=backend=user,ports={added}:80");
    assert_eq!(
        host.output_of(&["device", "add", "web", &card]).trim(),
        "net1"
    );
    assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, added)).is_err());

    host.output_of(&["stop", "--timeout=0", "web"]);
    host.output_of(&["start", "web"]);
    wait_until("the guest answers again", is_answered);
    host.output_of(&["rm", "--force", "web"]);
    wait_until("the ports are free", || {
        [port, added]
            .iter()
            .all(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_ok())
    });
}

#[test]
#[ignore = "needs a Mac with the guest of the lab"]
fn a_missing_program_is_named_with_its_installation() {
    let host = Host::new();
    let mut command = host.run(&["--net=backend=user"]);
    command.env("PATH", "/usr/bin:/bin").stdin(Stdio::null());
    let message = refusal(&run_program(&mut command).unwrap());
    for part in [
        "`gvproxy` is not installed",
        "https://github.com/containers/gvisor-tap-vsock/releases",
    ] {
        assert!(message.contains(part), "{message}");
    }
}
