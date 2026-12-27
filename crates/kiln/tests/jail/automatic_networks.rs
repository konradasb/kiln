//! Automatic networks that are created outside the jail.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::num::NonZero;
use std::os::fd::OwnedFd;
use std::os::unix::fs::chown;
use std::process::Command;
use std::time::Duration;
use std::{fs, thread};

use kiln_lab_files::kiln_program;
use kiln_sdk::spec::SpecOverrides;
use kiln_sdk::{
    Client, CreateVm, ErrorCode, NewNetwork, SnapshotOptions, UpdateVm, create_networks,
};
use nix::sched::{CloneFlags, unshare};
use serde_json::json;

use super::{GROUP, Jailed, Root, USER, request, wait_until};

/// A guest that runs the commands from a connection.
const OBEY: &str = "while true; do busybox nc -l -p 7000 -e /bin/sh; done";

/// Creates a network outside the jail.
fn new_network() -> NewNetwork<OwnedFd> {
    let card = serde_json::from_value(json!({ "backend": "automatic" })).unwrap();
    let one = NonZero::new(1).unwrap();
    let mut networks = create_networks(&mut Command::new(kiln_program()), &card, one).unwrap();
    networks.remove(0)
}

/// Returns whether the guest at this address can connect to a server of the host.
fn reaches_host(guest: Ipv4Addr) -> bool {
    let server = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    let port = server.local_addr().unwrap().port();
    thread::spawn(move || {
        for client in server.incoming() {
            let _ = client.unwrap().write_all(b"REACHED\n");
        }
    });
    let mut output = String::new();
    wait_until("the guest answers", || {
        output = try_to_ask(guest, port).unwrap_or_default();
        output.contains("END")
    });
    output.contains("REACHED")
}

/// Makes the guest connect to a port of the host, if it already runs commands. Returns its output.
fn try_to_ask(guest: Ipv4Addr, port: u16) -> Option<String> {
    let guest = SocketAddr::from((guest, 7000));
    let mut stream = TcpStream::connect_timeout(&guest, Duration::from_secs(1)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let host = stream.local_addr().ok()?.ip();
    writeln!(
        stream,
        "busybox nc -w 1 {host} {port} </dev/null; echo END; exit"
    )
    .ok()?;
    let mut output = String::new();
    stream.read_to_string(&mut output).ok()?;
    Some(output)
}

#[test]
#[ignore = "needs a lab host"]
fn a_new_and_a_restored_vm_in_a_jail_have_an_egress_policy() {
    // The packet filter of the host does not apply in a new network namespace.
    unshare(CloneFlags::CLONE_NEWNET).unwrap();
    fs::write("/proc/sys/net/ipv4/ip_forward", "1").unwrap();
    let root = Root::new();
    let mut spec = request(OBEY)["spec"].take();
    spec["networks"] = json!([{ "backend": "automatic", "reach": [] }]);
    let spec: kiln_sdk::spec::VmSpec = serde_json::from_value(spec).unwrap();
    let _jailed = Jailed::start(&root, &mut root.jail());
    let client = Client::new(root.api());

    let refused = client.create(&CreateVm::new(spec.clone())).unwrap_err();
    assert_eq!(refused.code(), Some(ErrorCode::NetworkNotMade), "{refused}");

    let network = new_network();
    let request = CreateVm::new(spec).with_network("net0", &network).started();
    let vm = client.create(&request).unwrap();
    // The VM has its own copies of the files.
    drop(network);
    let address = vm.addresses["net0"];
    assert!(!reaches_host(address));
    let allowed = json!({ "networks": { "net0": { "reach": ["everything"] } } });
    let allowed: UpdateVm = serde_json::from_value(allowed).unwrap();
    client.update("web", &allowed).unwrap();
    assert!(reaches_host(address));

    let other = Root::new();
    let snapshot = other.0.join("snapshot");
    let saved = client.create_snapshot("web", &snapshot, &SnapshotOptions::default());
    saved.unwrap();
    for path in ["", "state", "memory"] {
        chown(snapshot.join(path), Some(USER), Some(GROUP)).unwrap();
    }
    let _other_jailed = Jailed::start(&other, &mut other.jail());
    let overrides = json!({ "networks": { "net0": { "reach": [] } } });
    let overrides: SpecOverrides = serde_json::from_value(overrides).unwrap();
    let network = new_network();
    let request = CreateVm::from_snapshot("/snapshot", overrides);
    let request = request.with_network("net0", &network).started();
    let restored = Client::new(other.api()).create(&request).unwrap();
    let new_address = restored.addresses["net0"];
    assert_ne!(new_address, address);
    assert!(!reaches_host(new_address));
    assert!(reaches_host(address));

    // A stopped VM keeps its network, so it can be started again.
    client.stop("web").unwrap();
    let vm = client.start("web").unwrap();
    assert_eq!(vm.addresses["net0"], address);
    assert!(reaches_host(address));
}

#[test]
#[ignore = "needs a lab host"]
fn a_network_belongs_to_a_card_with_the_backend_automatic() {
    let root = Root::new();
    let _jailed = Jailed::start(&root, &mut root.jail());
    let client = Client::new(root.api());
    let network = new_network();
    let problem = |networks| {
        let mut spec = request("true")["spec"].take();
        spec["networks"] = networks;
        let spec = serde_json::from_value(spec).unwrap();
        let request = CreateVm::new(spec).with_network("net0", &network);
        let error = client.create(&request).unwrap_err();
        assert_eq!(error.code(), Some(ErrorCode::InvalidValue), "{error}");
        error.to_string()
    };
    let missing = problem(json!([]));
    assert!(
        missing.contains("does not have a network card"),
        "{missing}"
    );
    let other = problem(json!([{ "tap": "tap0" }]));
    assert!(other.contains("is not `automatic`"), "{other}");
    let queues = problem(json!([{ "backend": "automatic", "queues": 2 }]));
    assert!(queues.contains("1 queue pairs"), "{queues}");
}
