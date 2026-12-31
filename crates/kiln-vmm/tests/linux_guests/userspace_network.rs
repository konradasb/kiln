//! Guests with a userspace network, which the passt of the lab host provides.

use std::fs;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::os::fd::OwnedFd;
use std::process::Command;
use std::sync::atomic::{AtomicU16, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_spec::{NetworkBackend, NetworkSpec, VmSpec};
use kiln_vmm::{Action, Child, ChildNetwork, PausedMachine, Provisions, Vm, start_user_network};

use crate::automatic_network::{
    ANSWER, HOST, Outside, PORT, answer_questions, run_script, wait_for_answer,
};
use crate::forks::{Console, child, confine, end};
use crate::machine::spec_with_root;
use crate::network_namespace::ip;
use crate::own_process::{fork, has_run_alone};
use crate::reach::{ASK_PUBLIC_NAME, OBEY, ask};
use crate::restore::moved;

/// Connects to the outside peer, which returns the source address of the connection.
const ASK_OUTSIDE: &str = "busybox nc -w 1 10.88.0.2 5000 </dev/null || echo NOT-REACHED";

/// Returns a machine on a userspace network, and the address on the host that forwards to the
/// guest. The port is unique among the tests, because passt processes are looked up by it.
fn spec() -> (VmSpec, SocketAddr) {
    static NEXT_PORT: AtomicU16 = AtomicU16::new(17_000);
    let port = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
    let mut spec = spec_with_root();
    spec.networks.push(NetworkSpec {
        backend: NetworkBackend::User,
        ports: vec![format!("{port}:{PORT}").parse().unwrap()],
        ..NetworkSpec::default()
    });
    (spec, (Ipv4Addr::LOCALHOST, port).into())
}

/// Returns the first name server of the host, to which passt forwards queries.
fn first_name_server() -> Ipv4Addr {
    let settings = fs::read_to_string("/etc/resolv.conf").unwrap();
    let mut servers = settings
        .lines()
        .filter_map(|line| line.strip_prefix("nameserver "));
    servers
        .find_map(|server| server.trim().parse().ok())
        .unwrap()
}

/// Starts a guest that runs commands, and waits until it is ready. passt accepts connections for a
/// guest that is still booting, and these connections then hang.
fn start_obeying(spec: VmSpec) -> Vm {
    let (mut console, vm) = start(spec, &format!("echo READY yes; {OBEY}"));
    assert_eq!(console.after("READY "), "yes");
    vm
}

/// Starts a guest that runs a script. Returns it with its console.
fn start(mut spec: VmSpec, script: &str) -> (Console, Vm) {
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{script}\""));
    let (console, files) = Console::new();
    let mut vm = Vm::new(spec, Some(files)).unwrap();
    vm.act(Action::Start).unwrap();
    (console, vm)
}

/// Returns the ID of the passt process that listens at an address.
fn passt_process(published: SocketAddr) -> Option<String> {
    let argument = format!("{}/{}:", published.ip(), published.port());
    let processes = fs::read_dir("/proc").unwrap();
    processes.flatten().find_map(|process| {
        let arguments = fs::read_to_string(process.path().join("cmdline")).ok()?;
        let is_it = arguments.contains("passt") && arguments.contains(&argument);
        is_it.then(|| process.file_name().into_string().unwrap())
    })
}

/// Waits until the passt process that listens at an address has exited.
fn wait_for_end_of_passt(published: SocketAddr) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while passt_process(published).is_some() {
        assert!(Instant::now() < deadline, "passt still runs");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_reaches_other_hosts_but_not_the_loopback_interface() {
    let _outside = Outside::of_new_host();
    let (spec, published) = spec();
    ip(&["route", "add", "default", "via", "10.88.0.2"]);
    // Unlike an automatic network, this one can use a name server on the host's loopback interface.
    let names = UdpSocket::bind((first_name_server(), 53)).unwrap();
    thread::spawn(move || answer_questions(&names));
    // By default, passt maps the gateway to the host's loopback interface.
    let _listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 5001)).unwrap();
    let output = run_script(
        spec,
        &format!(
            "{ASK_OUTSIDE}; busybox nslookup kiln.test 198.18.0.1; \
             busybox nc -w 1 198.18.0.1 5001 </dev/null || echo NO-LOOPBACK; \
             busybox ip link show eth0"
        ),
    );
    assert!(output.contains(&format!("SEEN-AS {HOST}")), "{output}");
    assert!(output.contains("10.9.8.7"), "{output}");
    assert!(output.contains("NO-LOOPBACK"), "{output}");
    assert!(output.contains("mtu 65520"), "{output}");
    wait_for_end_of_passt(published);
}

#[test]
#[ignore = "needs a lab host"]
fn reach_applies_to_a_userspace_network() {
    let _outside = Outside::of_new_host();
    let (mut spec, published) = spec();
    spec.networks[0].reach = Some(Vec::new());
    let mut vm = start_obeying(spec);
    let output = ask(published, ASK_OUTSIDE);
    assert!(output.contains("NOT-REACHED"), "{output}");
    let reach = vec!["tcp:10.88.0.2:5000".parse().unwrap()];
    vm.allow_only("net0", reach).unwrap();
    let output = ask(published, ASK_OUTSIDE);
    assert!(output.contains("SEEN-AS"), "{output}");
    let reach = vec!["other.test".parse().unwrap()];
    vm.allow_only("net0", reach).unwrap();
    let output = ask(published, ASK_PUBLIC_NAME);
    assert!(output.contains("NXDOMAIN"), "{output}");
}

/// The packet filter lets no request through to passt, so Kiln itself must answer.
#[test]
#[ignore = "needs a lab host"]
fn a_guest_with_a_policy_receives_its_address_by_dhcp() {
    let (mut spec, _) = spec();
    spec.networks[0].reach = Some(Vec::new());
    let ask = "busybox udhcpc -n -q -t 3 -T 1 -i eth0 -s /bin/true 2>&1 || \
               echo udhcpc: lease of nothing";
    let (mut console, _vm) = start(spec, ask);
    let lease = console.after("udhcpc: lease of ");
    assert!(
        lease.starts_with("198.18.0.2 obtained from 198.18.0.1"),
        "{lease}"
    );
}

/// Before the change, passt answers the requests. It never receives them afterwards.
#[test]
#[ignore = "needs a lab host"]
fn a_policy_for_a_running_guest_keeps_its_dhcp() {
    let _outside = Outside::of_new_host();
    let (mut spec, published) = spec();
    let ports = std::mem::take(&mut spec.networks[0].ports);
    let connection = OwnedFd::from(start_user_network(&ports).unwrap());
    spec.networks[0].socket = Some("/dev/fd/5".into());
    let script = format!("echo READY yes; {OBEY}");
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{script}\""));
    let (mut console, files) = Console::new();
    let provisions = Provisions {
        files: [(5, connection)].into_iter().collect(),
        ..Some(files).into()
    };
    let mut vm = Vm::new(spec, provisions).unwrap();
    vm.act(Action::Start).unwrap();
    assert_eq!(console.after("READY "), "yes");
    vm.allow_only("net0", Vec::new()).unwrap();
    let request = "busybox udhcpc -n -q -t 3 -T 1 -i eth0 -s /bin/true";
    let output = ask(published, request);
    assert!(output.contains("lease of 198.18.0.2 obtained"), "{output}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_survives_the_end_of_passt() {
    let _outside = Outside::of_new_host();
    let (spec, published) = spec();
    // The guest continues to send, and prints a line afterwards.
    let script =
        "while true; do busybox ping -c 1 -W 1 198.18.0.1 >/dev/null; echo ALIVE yes; done";
    let (mut console, mut vm) = start(spec, script);
    assert_eq!(console.after("ALIVE "), "yes");
    let process = passt_process(published).unwrap();
    let killed = Command::new("kill").arg(process).status().unwrap();
    assert!(killed.success());
    wait_for_end_of_passt(published);
    for _ in 0..3 {
        assert_eq!(console.after("ALIVE "), "yes");
    }
    vm.act(Action::Pause).unwrap();
    vm.act(Action::Resume).unwrap();
    assert_eq!(console.after("ALIVE "), "yes");
}

#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_is_on_a_new_network() {
    let _outside = Outside::of_new_host();
    let (mut spec, published) = spec();
    let script = format!("echo READY yes; {OBEY}");
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{script}\""));
    spec.name_devices();
    let (mut console, files) = Console::new();
    let machine = PausedMachine::new(spec, Some(files)).unwrap();
    let running = machine.resume().unwrap();
    assert_eq!(console.after("READY "), "yes");
    let running = moved(running.pause().unwrap()).resume().unwrap();
    let output = ask(published, ASK_OUTSIDE);
    assert!(output.contains(&format!("SEEN-AS {HOST}")), "{output}");
    drop(running);
    wait_for_end_of_passt(published);
}

#[test]
#[ignore = "needs a lab host"]
fn each_child_has_its_own_network() {
    if has_run_alone() {
        return;
    }
    let _outside = Outside::of_new_host();
    let (mut spec, published) = spec();
    let (_, of_child) = self::spec();
    let of_child_spec = format!("{}:{PORT}", of_child.port()).parse().unwrap();
    spec.lifecycle.forkable = true;
    let script = format!(
        "(while true; do busybox nc 10.88.0.2 5000 </dev/null; busybox usleep 20000; done) & {ANSWER}"
    );
    let (mut console, mut vm) = start(spec, &script);
    assert_eq!(console.after("SEEN-AS "), HOST);
    wait_for_answer(published);

    // The client starts passt, because a VM process can no longer start programs.
    let networks = [vec![of_child_spec], Vec::new()].map(|ports| ChildNetwork::User {
        stream: start_user_network(&ports).unwrap(),
        ports,
    });
    let (mut consoles, files): (Vec<_>, Vec<_>) = networks.iter().map(|_| Console::new()).unzip();
    let (end_reader, end_writer) = std::io::pipe().unwrap();
    let forking = thread::spawn(move || {
        confine(&vm);
        let children = files
            .into_iter()
            .zip(networks)
            .map(|(files, network)| Child {
                networks: vec![network],
                ..child("child", files, end_reader.try_clone().unwrap().into())
            });
        let forked = fork(&mut vm, children.collect(), Vec::new()).unwrap();
        let children: Vec<_> = forked.children.into_iter().map(Result::unwrap).collect();
        (children, vm)
    });
    let (children, vm) = forking.join().unwrap();
    for console in &mut consoles {
        // The first line can be from a connection of the parent.
        for _ in 0..5 {
            // A kernel message can follow on the same line.
            let seen = console.after("SEEN-AS ");
            assert!(seen.starts_with(HOST), "{seen}");
        }
    }
    wait_for_answer(published);
    drop(vm);
    wait_for_answer(of_child);
    wait_for_end_of_passt(published);
    end(children, end_writer);
    wait_for_end_of_passt(of_child);
}

#[test]
#[ignore = "needs a lab host"]
fn a_client_can_pass_an_open_connection() {
    let _outside = Outside::of_new_host();
    let (mut spec, published) = spec();
    let ports = std::mem::take(&mut spec.networks[0].ports);
    let connection = OwnedFd::from(start_user_network(&ports).unwrap());
    spec.networks[0].socket = Some("/dev/fd/5".into());
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{ANSWER}\""));
    let mut vm = Vm::new(
        spec.clone(),
        Provisions {
            files: [(5, connection)].into_iter().collect(),
            ..Provisions::default()
        },
    )
    .unwrap();
    vm.act(Action::Start).unwrap();
    wait_for_answer(published);
    drop(vm);
    wait_for_end_of_passt(published);

    // No program listens on this socket.
    spec.networks[0].socket = Some("/nothing/passt.sock".into());
    let error = Vm::new(spec, None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::UserNetworkNotMade);
    assert!(error.to_string().contains("/nothing/passt.sock"), "{error}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_port_in_use_is_refused() {
    let _outside = Outside::of_new_host();
    let (spec, published) = spec();
    let _listener = TcpListener::bind(published).unwrap();
    let error = Vm::new(spec, None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::UserNetworkNotMade);
    assert!(error.to_string().contains("in use"), "{error}");
}
