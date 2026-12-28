//! Forks of VMs with a network.

use std::fs::File;
use std::io::{BufRead, BufReader, Write, pipe};
use std::net::{SocketAddr, TcpStream};
use std::thread;
use std::time::Duration;

use kiln_error_codes::ErrorCode;
use kiln_spec::{NetworkSpec, VmSpec};
use kiln_vmm::{
    Action, Child, ChildNetwork, HostNetwork, MachineError, Tap, VhostFile, Vm, new_host_network,
};

use crate::automatic_network::{
    ANSWER, HOST, Outside, PORT, guest_address, spec, wait_for_answer, wait_until_nothing_is_left,
};
use crate::forks::{Console, child, confine, end};
use crate::machine::spec_with_root;
use crate::network_namespace::{MTU, enter_with_tap, ip};
use crate::own_process::{fork, has_run_alone};

/// The number of children.
const CHILDREN: usize = 4;

/// The port at which a guest returns all received data.
const ECHO_PORT: u16 = 7001;

/// The time limit for the response of a guest.
const PATIENCE: Duration = Duration::from_secs(60);

/// Returns a forkable guest that responds to connections, and continuously connects to the outside
/// peer. After each connection, it prints the MAC address of its gateway from its neighbour cache.
fn talking_spec() -> VmSpec {
    let mut spec = spec();
    spec.lifecycle.forkable = true;
    spec.cpu.count = 2;
    spec.networks[0].queues = 2;
    let script = format!(
        "busybox mount -t proc none /proc; \
         busybox nc -lk -p {ECHO_PORT} -e busybox cat & \
         (while true; do busybox nc 10.88.0.2 5000 </dev/null; \
         echo GATEWAY $(busybox grep -o '..:..:..:..:..:..' /proc/net/arp); \
         busybox usleep 20000; done) & \
         {ANSWER}"
    );
    // A warning of the kernel could interrupt a line of the script.
    spec.boot.extra_arguments = Some(format!("quiet init=/bin/sh -- -c \"{script}\""));
    spec
}

/// Sends a line over a connection, and checks the returned one.
fn echo(stream: &mut BufReader<TcpStream>, line: &str) {
    writeln!(stream.get_mut(), "{line}").unwrap();
    let mut echoed = String::new();
    stream.read_line(&mut echoed).unwrap();
    assert_eq!(echoed.trim_end(), line);
}

#[test]
#[ignore = "needs a lab host"]
fn a_parent_and_its_children_use_the_network_at_the_same_time() {
    if has_run_alone() {
        return;
    }
    let _outside = Outside::of_new_host();
    let (mut console, files) = Console::new();
    let mut vm = Vm::new(talking_spec(), Some(files)).unwrap();
    vm.act(Action::Start).unwrap();
    assert_eq!(console.after("SEEN-AS "), HOST);
    let gateway = console.after("GATEWAY ");
    assert_eq!(gateway.len(), "00:00:00:00:00:00".len(), "{gateway}");
    let of_parent = guest_address();
    wait_for_answer(of_parent);
    let connection = TcpStream::connect((of_parent.ip(), ECHO_PORT)).unwrap();
    connection.set_read_timeout(Some(PATIENCE)).unwrap();
    let mut connection = BufReader::new(connection);
    echo(&mut connection, "before");

    // The client creates the networks, because this process no longer can.
    let networks: Vec<_> = (0..CHILDREN)
        .map(|_| new_host_network(&vm.spec().networks[0]).unwrap())
        .collect();
    let addresses: Vec<_> = networks
        .iter()
        .map(|network: &HostNetwork| SocketAddr::from((network.address, PORT)))
        .collect();
    let (mut consoles, files): (Vec<_>, Vec<_>) = (0..CHILDREN).map(|_| Console::new()).unzip();
    let (end_reader, end_writer) = pipe().unwrap();
    let forking = thread::spawn(move || {
        confine(&vm);
        let children = files
            .into_iter()
            .zip(networks)
            .map(|(files, network)| Child {
                networks: vec![ChildNetwork::Automatic(network)],
                ..child("child", files, end_reader.try_clone().unwrap().into())
            });
        let forked = fork(&mut vm, children.collect(), Vec::new()).unwrap();
        let children: Vec<_> = forked.children.into_iter().map(Result::unwrap).collect();
        (children, vm)
    });
    let (children, vm) = forking.join().unwrap();

    for console in &mut consoles {
        // The first line can be from a connection of the parent, which is reset in the child if it
        // was open during the fork.
        console.after("SEEN-AS ");
        for _ in 0..5 {
            assert_eq!(console.after("SEEN-AS "), HOST);
        }
        // With another address, the child would lose its frames until Linux detects the change.
        assert_eq!(console.after("GATEWAY "), gateway);
    }
    // The parent still has its connections, and no child has them.
    echo(&mut connection, "after");
    for address in addresses.iter().chain([&of_parent]) {
        wait_for_answer(*address);
    }
    // The children do not depend on their parent.
    drop((connection, vm));
    for (console, address) in consoles.iter_mut().zip(&addresses) {
        for _ in 0..5 {
            assert_eq!(console.after("SEEN-AS "), HOST);
        }
        wait_for_answer(*address);
    }
    end(children, end_writer);
    wait_until_nothing_is_left();
}

#[test]
#[ignore = "needs a lab host"]
fn a_child_cannot_have_a_different_type_of_network() {
    if has_run_alone() {
        return;
    }
    enter_with_tap("parent", "10.99.0.1/24");
    for (name, mtu) in [("same", MTU), ("larger", "1500"), ("refused", MTU)] {
        ip(&["tuntap", "add", name, "mode", "tap", "vnet_hdr"]);
        ip(&["link", "set", name, "mtu", mtu, "up"]);
    }
    let mut spec = spec_with_root();
    spec.lifecycle.forkable = true;
    spec.networks.push(NetworkSpec {
        tap: Some("parent".to_owned()),
        vhost: true,
        ..NetworkSpec::default()
    });
    spec.boot.extra_arguments = Some("init=/bin/sh -- -c \"echo UP; busybox sleep 60\"".to_owned());
    let (mut console, files) = Console::new();
    let mut vm = Vm::new(spec, Some(files)).unwrap();
    vm.act(Action::Start).unwrap();
    console.after("UP");
    let taps = ["same", "larger", "refused"].map(|name| (name, Tap::open(name, 1).unwrap()));
    // The driver refuses a second owner.
    let mut options = File::options();
    let options = options.read(true).write(true);
    let owned = options.open("/dev/vhost-net").unwrap();
    let copy = VhostFile::from_passed(owned.try_clone().unwrap().into()).unwrap();
    let _connection = copy.connect().unwrap();
    let owned = VhostFile::from_passed(owned.into()).unwrap();
    let (end_reader, end_writer) = pipe().unwrap();
    let ends = [(); 4].map(|()| end_reader.try_clone().unwrap());
    let forking = thread::spawn(move || {
        confine(&vm);
        let [same_end, larger_end, refused_end, unused_end] = ends;
        let without = |name, end| Child {
            metadata: None,
            console: None,
            on_stop: None,
            networks: Vec::new(),
            vsock: None,
            overlays: Vec::new(),
            name: String::from(name),
            files: vec![end],
            run: Box::new(|_, _| 1),
        };
        let refused = fork(
            &mut vm,
            vec![without("cut-off", unused_end.into())],
            Vec::new(),
        );
        let [same, larger, mut served_by_kiln] = taps.map(|(name, tap)| ChildNetwork::Tap {
            name: name.to_owned(),
            tap,
            vhost: Vec::new(),
        });
        if let ChildNetwork::Tap { vhost, .. } = &mut served_by_kiln {
            vhost.push(owned);
        }
        let children = vec![
            Child {
                networks: vec![same],
                run: Box::new(|vm, _| {
                    let card = vm.unwrap().spec().networks[0].clone();
                    u8::from(card.tap.as_deref() != Some("same") || card.vhost)
                }),
                ..without("same", same_end.into())
            },
            Child {
                networks: vec![larger],
                run: Box::new(|vm, _| {
                    u8::from(!matches!(vm, Err(MachineError::NetworkChanged { .. })))
                }),
                ..without("larger", larger_end.into())
            },
            Child {
                networks: vec![served_by_kiln],
                run: Box::new(|vm, _| u8::from(vm.unwrap().spec().networks[0].vhost)),
                ..without("refused", refused_end.into())
            },
        ];
        let forked = fork(&mut vm, children, Vec::new()).unwrap();
        let children: Vec<_> = forked.children.into_iter().map(Result::unwrap).collect();
        (refused.unwrap_err().code(), children)
    });
    let (refused, children) = forking.join().unwrap();
    assert_eq!(refused, ErrorCode::InvalidValue);
    end(children, end_writer);
}
