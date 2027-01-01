//! Automatic networks. The host is a network namespace that is connected to another one, so the
//! network of the real host does not change.

use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::process::Command;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use kiln_host_network::{HostNetwork, host_name_server};
use kiln_spec::{NetworkBackend, NetworkSpec, VmSpec};
use kiln_vmm::{Action, Vm};
use rustix::thread::gettid;

use crate::machine::{run, spec_with_root};
use crate::network_namespace::{enter, ip};
use crate::scratch_file::ScratchFile;

/// The address of the host on the outside network.
pub(crate) const HOST: &str = "10.88.0.1";

/// The address of the outside peer, which has no route to the guests.
const OUTSIDE: Ipv4Addr = Ipv4Addr::new(10, 88, 0, 2);

/// A public address of the outside peer. Nothing leaves the network namespace of the test.
const PUBLIC: &str = "11.22.33.44";

/// The port at which a guest responds.
pub(crate) const PORT: u16 = 7000;

/// A command with which a guest responds to each connection.
pub(crate) const ANSWER: &str = "while true; do busybox nc -l -p 7000 -e echo FROM-GUEST; done";

/// The flags and counts in a response of the outside name server: a response without an error, one
/// question and one answer.
const NAME_SERVER_RESPONSE: [u8; 10] = [0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0];

/// The answer record without its address: an address for the name in the question, valid for 60
/// seconds.
const RECORD: [u8; 12] = [0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4];

/// A peer on the outside network.
pub(crate) struct Outside {
    /// The addresses to connect to.
    attempts: Sender<SocketAddr>,
    /// The received data for each connection.
    answers: Receiver<Option<String>>,
}

impl Outside {
    /// Moves this thread to a network namespace that represents the host, and starts the outside
    /// peer.
    pub(crate) fn of_new_host() -> Self {
        enter();
        ip(&["link", "set", "lo", "up"]);
        fs::write("/proc/sys/net/ipv4/ip_forward", "1").unwrap();
        let (number_sender, number) = channel();
        let (cable_sender, cable) = channel();
        let (ready_sender, ready) = channel();
        let (attempts, attempt_receiver) = channel();
        let (answer_sender, answers) = channel();
        let name_server = host_name_server().unwrap();
        thread::spawn(move || {
            enter();
            number_sender.send(gettid().as_raw_nonzero()).unwrap();
            let () = cable.recv().unwrap();
            ip(&["address", "add", &format!("{OUTSIDE}/24"), "dev", "cable"]);
            for address in [name_server.to_string(), PUBLIC.to_owned()] {
                let address = format!("{address}/32");
                ip(&["address", "add", &address, "dev", "cable"]);
            }
            ip(&["link", "set", "cable", "up"]);
            ip(&["route", "add", "198.18.0.0/15", "via", HOST]);
            let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 5000)).unwrap();
            let names = UdpSocket::bind((name_server, 53)).unwrap();
            thread::spawn(move || say_who_connects(&listener));
            thread::spawn(move || answer_questions(&names));
            ready_sender.send(()).unwrap();
            for address in attempt_receiver {
                answer_sender.send(try_to_read(address)).unwrap();
            }
        });
        let number = number.recv().unwrap().to_string();
        ip(&[
            "link", "add", "outside", "type", "veth", "peer", "name", "cable", "netns", &number,
        ]);
        ip(&["address", "add", &format!("{HOST}/24"), "dev", "outside"]);
        ip(&["link", "set", "outside", "up"]);
        cable_sender.send(()).unwrap();
        ready.recv().unwrap();
        for address in [&*name_server.to_string(), PUBLIC] {
            ip(&["route", "add", address, "dev", "outside"]);
        }
        Self { attempts, answers }
    }

    /// Connects from the outside to an address, and returns the received data.
    fn read(&self, address: SocketAddr) -> Option<String> {
        self.attempts.send(address).unwrap();
        self.answers.recv().unwrap()
    }
}

/// Sends each client its own address.
fn say_who_connects(listener: &TcpListener) {
    loop {
        let (mut stream, peer) = listener.accept().unwrap();
        writeln!(stream, "SEEN-AS {}", peer.ip()).unwrap();
    }
}

/// Answers each query with the address 11.22.33.44 for `public.test`, and with 10.9.8.7 for any
/// other name.
pub(crate) fn answer_questions(socket: &UdpSocket) {
    let mut question = [0; 512];
    loop {
        let (size, peer) = socket.recv_from(&mut question).unwrap();
        let (number, rest) = question[..size].split_at(2);
        // The rest of the question after ten bytes of flags and counts.
        let name_size = rest[10..].iter().position(|byte| *byte == 0).unwrap() + 5;
        let asked = &rest[10..10 + name_size];
        let address = if asked.starts_with(b"\x06public") {
            [11, 22, 33, 44]
        } else {
            [10, 9, 8, 7]
        };
        let answer = [number, &NAME_SERVER_RESPONSE, asked, &RECORD, &address].concat();
        socket.send_to(&answer, peer).unwrap();
    }
}

/// Connects to an address, and returns the received data if the connection succeeds.
fn try_to_read(address: SocketAddr) -> Option<String> {
    let limit = Duration::from_secs(1);
    let mut stream = TcpStream::connect_timeout(&address, limit).ok()?;
    stream.set_read_timeout(Some(limit)).unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).ok()?;
    Some(text)
}

/// Returns a machine with an automatic network.
pub(crate) fn spec() -> VmSpec {
    let mut spec = spec_with_root();
    spec.networks.push(NetworkSpec {
        backend: NetworkBackend::Automatic,
        ..NetworkSpec::default()
    });
    spec
}

/// Runs a script in a guest that receives its address from the kernel command line.
pub(crate) fn run_script(spec: VmSpec, script: &str) -> String {
    let arguments = spec.kernel_arguments();
    run(
        spec,
        &format!("{arguments} init=/bin/sh -- -c \"{script}; busybox reboot -f\""),
    )
}

/// Starts a guest that responds to each connection.
fn start_answering() -> Vm {
    let mut spec = spec();
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{ANSWER}\""));
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    vm
}

/// Returns the address of the only guest, derived from that of the host side.
pub(crate) fn guest_address() -> SocketAddr {
    let output = Command::new("ip")
        .args(["-4", "-o", "address", "show"])
        .output()
        .unwrap();
    let output = String::from_utf8(output.stdout).unwrap();
    let host_ends = output.split_whitespace().filter_map(|word| {
        let address = word.strip_suffix("/31")?;
        address.parse::<Ipv4Addr>().ok()
    });
    let host_ends: Vec<_> = host_ends.collect();
    assert_eq!(host_ends.len(), 1, "{output}");
    SocketAddr::from((Ipv4Addr::from_bits(host_ends[0].to_bits() + 1), PORT))
}

/// Waits until the host receives a response from a guest.
pub(crate) fn wait_for_answer(address: SocketAddr) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while try_to_read(address).as_deref() != Some("FROM-GUEST\n") {
        assert!(Instant::now() < deadline, "no answer from {address}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Returns the nftables rules of the host.
fn host_rules() -> String {
    let output = Command::new("nft").args(["list", "ruleset"]).output();
    String::from_utf8(output.unwrap().stdout).unwrap()
}

/// Returns the interfaces and nftables rules of Kiln.
fn left() -> String {
    let interfaces = Command::new("ip").args(["-o", "link"]).output();
    let interfaces = String::from_utf8(interfaces.unwrap().stdout).unwrap();
    let rules = host_rules();
    let lines = interfaces.lines().chain(rules.lines());
    lines.filter(|line| line.contains("kiln")).collect()
}

/// Waits until the networks of all VMs are removed. The kernel removes them in the background.
pub(crate) fn wait_until_nothing_is_left() {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !left().is_empty() {
        assert!(Instant::now() < deadline, "left: {}", left());
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_can_reach_the_networks_of_the_host() {
    let _outside = Outside::of_new_host();
    let output = run_script(
        spec(),
        "busybox nc 10.88.0.2 5000 </dev/null; busybox nslookup kiln.test 198.18.0.1",
    );
    assert!(output.contains(&format!("SEEN-AS {HOST}")), "{output}");
    assert!(output.contains("10.9.8.7"), "{output}");
    wait_until_nothing_is_left();
}

/// Distributions without a static address ask for one, also if the guest may not reach anything.
#[test]
#[ignore = "needs a lab host"]
fn a_guest_receives_its_address_by_dhcp() {
    let _outside = Outside::of_new_host();
    let ask = |spec: VmSpec, card: &str| {
        let arguments = spec.kernel_arguments();
        let (without_address, _) = arguments.split_once(" ip=").unwrap();
        let script = format!(
            "busybox ip link set {card} up; \
             busybox udhcpc -n -q -t 3 -T 1 -i {card} -s /bin/true 2>&1; busybox reboot -f"
        );
        let arguments = format!("{without_address} init=/bin/sh -- -c \"{script}\"");
        run(spec, &arguments)
    };
    let lease = "lease of 198.18.0.2 obtained from 198.18.0.1, lease time 4294967295";
    let mut isolated = spec();
    isolated.networks[0].reach = Some(Vec::new());
    for spec in [spec(), isolated] {
        let output = ask(spec, "eth0");
        assert!(output.contains(lease), "{output}");
    }
    // A second lease would give both cards the same address.
    let mut two = spec();
    two.networks.push(two.networks[0].clone());
    let output = ask(two, "eth1");
    assert!(output.contains("no lease"), "{output}");
    wait_until_nothing_is_left();
}

/// Additional queues would cause more uevents on the host, which delays clones.
#[test]
#[ignore = "needs a lab host"]
fn the_interface_on_the_host_has_one_queue_per_direction() {
    let _outside = Outside::of_new_host();
    let _vm = start_answering();
    let output = Command::new("ip").args(["-details", "-o", "link"]).output();
    let output = String::from_utf8(output.unwrap().stdout).unwrap();
    let interface = output.lines().find(|line| line.contains(": kiln")).unwrap();
    for queues in ["numtxqueues 1 ", "numrxqueues 1 "] {
        assert!(interface.contains(queues), "{interface}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn only_the_host_reaches_a_guest() {
    let outside = Outside::of_new_host();
    let vm = start_answering();
    let address = guest_address();
    wait_for_answer(address);
    // This guest cannot forge a sender address that passes the packet filter.
    let forged = format!("iif \"kiln0\" ip saddr != {} drop", address.ip());
    let rules = host_rules();
    assert!(rules.contains(&forged), "{rules}");
    assert_eq!(outside.read(address), None);
    // Another guest can still reach other destinations.
    let script = format!(
        "busybox nc 10.88.0.2 5000 </dev/null; \
         echo OTHER-GUEST: $(busybox nc -w 2 {} {PORT} </dev/null) END",
        address.ip()
    );
    let output = run_script(spec(), &script);
    assert!(output.contains(&format!("SEEN-AS {HOST}")), "{output}");
    assert!(output.contains("\nOTHER-GUEST: END"), "{output}");
    wait_for_answer(address);
    drop(vm);
}

/// The index of the host interface leads to the addresses, and both repeat on a host that creates
/// many VMs. Linux accepts the same address on two interfaces.
#[test]
#[ignore = "needs a lab host"]
fn a_guest_does_not_receive_addresses_that_are_in_use() {
    let _outside = Outside::of_new_host();
    ip(&[
        "link", "add", "taken", "type", "veth", "peer", "name", "other",
    ]);
    ip(&["link", "set", "taken", "up"]);
    // The namespace is new, so the interfaces of the guests have low indices.
    let taken = (1..=20).map(|number| Ipv4Addr::new(198, 18, 0, 2 * number));
    let taken: Vec<_> = taken.collect();
    for address in &taken {
        ip(&["address", "add", &format!("{address}/31"), "dev", "taken"]);
    }
    let vms = [(); 2].map(|()| start_answering());
    let addresses = vms.each_ref().map(|vm| vm.addresses()["net0"]);
    assert_ne!(addresses[0], addresses[1]);
    for address in addresses {
        let host_end = HostNetwork::host_for(address);
        assert!(!taken.contains(&host_end), "{address}");
        wait_for_answer((address, PORT).into());
    }
}

/// A rule of the administrator can replace the source address of all packets with that of the host.
#[test]
#[ignore = "needs a lab host"]
fn a_host_that_masquerades_all_packets_keeps_guests_apart() {
    let _outside = Outside::of_new_host();
    let chain = "{ type nat hook postrouting priority 90; masquerade; };";
    let rules = format!("table ip administrator {{ chain hide {chain} }}");
    let status = Command::new("nft").arg(rules).status().unwrap();
    assert!(status.success());
    let vm = start_answering();
    let address = guest_address();
    wait_for_answer(address);
    let script = format!(
        "busybox nc 10.88.0.2 5000 </dev/null; \
         echo OTHER-GUEST: $(busybox nc -w 2 {} {PORT} </dev/null) END",
        address.ip()
    );
    let output = run_script(spec(), &script);
    assert!(output.contains(&format!("SEEN-AS {HOST}")), "{output}");
    assert!(output.contains("\nOTHER-GUEST: END"), "{output}");
    wait_for_answer(address);
    drop(vm);
}

#[test]
#[ignore = "needs a lab host"]
fn the_error_on_a_host_with_too_many_networks_names_the_limit() {
    let _outside = Outside::of_new_host();
    let chain = "{ type filter hook prerouting priority 0; }";
    let chains = (0..1020).map(|number| format!("add chain ip others c{number} {chain}\n"));
    let rules = format!("add table ip others\n{}", chains.collect::<String>());
    let file = ScratchFile::new("chains");
    fs::write(file.path(), rules).unwrap();
    let status = Command::new("nft").arg("-f").arg(file.path()).status();
    assert!(status.unwrap().success());
    // The other chains of this hook belong to Kiln, and to the connection tracking of the kernel.
    let vms: Vec<_> = (0..8).map(|_| Vm::new(spec(), None)).collect();
    let error = vms.into_iter().find_map(Result::err).unwrap();
    assert!(error.to_string().contains("1,000 networks"), "{error}");
}
