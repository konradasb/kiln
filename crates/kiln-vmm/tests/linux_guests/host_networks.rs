//! The host side of automatic networks. The tests write the frames of a guest to the tap device
//! themselves, so they need no guest.

use std::fs;
use std::io::Write as _;
use std::net::{Ipv4Addr, UdpSocket};
use std::process::Command;
use std::time::{Duration, Instant};

use kiln_host_network::HostNetwork;
use kiln_spec::{NetworkBackend, NetworkSpec};
use kiln_test_process::in_own_process;
use kiln_vmm::new_host_network;
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

use crate::automatic_network::{
    HOST, Outside, host_rules, run_script, spec, wait_until_nothing_is_left,
};
use crate::scratch_file::ScratchFile;

/// The chain that an administrator can create for the networks of all VMs, as in
/// `docs/operations.md`.
const SHARED_RULE: &str = "table ip kiln {
    chain outgoing {
        type nat hook postrouting priority srcnat;
        iifname \"kiln*\" ip saddr 198.18.0.0/15 ip daddr != 198.18.0.0/15 masquerade
    }
}";

/// The address of each guest.
const GUEST: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 2);

/// The MAC address of the gateway.
const GATEWAY: [u8; 6] = *b"\x02kiln\x01";

/// The port of the host that receives packets.
const LISTENER: u16 = 6000;

/// The numbers of UDP and TCP.
const UDP: u8 = 17;
const TCP: u8 = 6;

/// The time after which a packet counts as dropped.
const PATIENCE: Duration = Duration::from_millis(500);

/// Creates an automatic network without a VM.
fn network() -> HostNetwork {
    let card = NetworkSpec {
        backend: NetworkBackend::Automatic,
        ..NetworkSpec::default()
    };
    new_host_network(&card).unwrap()
}

/// Applies nftables commands.
fn nft(commands: &str) {
    let file = ScratchFile::new("nftables-commands");
    fs::write(file.path(), commands).unwrap();
    let status = Command::new("nft").arg("-f").arg(file.path()).status();
    assert!(status.unwrap().success());
}

/// Has the guest of a network send an IPv4 packet.
fn send(network: &HostNetwork, protocol: u8, destination: Ipv4Addr, content: &[u8]) {
    let size = u16::try_from(20 + content.len()).unwrap().to_be_bytes();
    let mut header = [0; 20];
    header[0] = 0x45;
    header[2..4].copy_from_slice(&size);
    header[8] = 64;
    header[9] = protocol;
    header[12..16].copy_from_slice(&GUEST.octets());
    header[16..].copy_from_slice(&destination.octets());
    let words = header
        .chunks(2)
        .map(|word| u16::from_be_bytes([word[0], word[1]]));
    let sum: u32 = words.map(u32::from).sum();
    let sum = (sum & 0xffff) + (sum >> 16);
    let checksum = !u16::try_from((sum & 0xffff) + (sum >> 16)).unwrap();
    header[10..12].copy_from_slice(&checksum.to_be_bytes());
    let ethernet = [&GATEWAY[..], &[2, 0, 0, 0, 0, 9], &[8, 0]].concat();
    let frame = [&[0; 12], &ethernet[..], &header, content].concat();
    let queue = network.tap.queue(0).try_clone_to_owned().unwrap();
    fs::File::from(queue).write_all(&frame).unwrap();
}

/// Has the guest send a UDP packet with one byte, without a checksum.
fn send_datagram(network: &HostNetwork, destination: Ipv4Addr, ports: [u16; 2], byte: u8) {
    let [source, target] = ports.map(u16::to_be_bytes);
    let content = [source, target, [0, 9], [0, 0]].concat();
    send(network, UDP, destination, &[&content[..], &[byte]].concat());
}

/// Returns a socket of the host that receives packets from guests.
fn listener() -> (UdpSocket, Ipv4Addr) {
    let host = HOST.parse().unwrap();
    let socket = UdpSocket::bind((host, LISTENER)).unwrap();
    socket.set_read_timeout(Some(PATIENCE)).unwrap();
    (socket, host)
}

/// Returns the next byte that a guest has sent, and the address of the guest on the host.
fn receive(socket: &UdpSocket) -> Option<(u8, std::net::IpAddr)> {
    let mut byte = [0];
    let (_, peer) = socket.recv_from(&mut byte).ok()?;
    Some((byte[0], peer.ip()))
}

/// The host has no rules for these packets, so that its own traffic does not pay for them.
#[test]
#[ignore = "needs root"]
fn forged_packets_and_packets_to_other_guests_do_not_reach_the_host() {
    let _outside = Outside::of_new_host();
    let (socket, host) = listener();
    let networks = [network(), network()];
    let [own, other] = networks.each_ref().map(|network| network.address);
    nft(&format!(
        "table ip observer {{ chain arriving {{
            type filter hook prerouting priority -400;
            iifname \"kiln*\" ip saddr != {own} counter comment \"forged\"
            iifname \"kiln*\" ip daddr {other} counter comment \"foreign\"
            iifname \"kiln*\" counter comment \"all\"
        }}
        }}"
    ));
    send_datagram(&networks[0], other, [5000, LISTENER], 1);
    // Linux does not translate the address of a packet that belongs to no connection: a TCP reset.
    let ports = [5000, 80].map(u16::to_be_bytes).concat();
    let reset = [&ports[..], &[0; 8], &[0x50, 4, 0, 0, 0, 0, 0, 0]].concat();
    send(&networks[0], TCP, host, &reset);
    send_datagram(&networks[0], host, [5001, LISTENER], 2);
    assert_eq!(receive(&socket), Some((2, own.into())));
    let rules = host_rules();
    for (comment, count) in [("forged", 0), ("foreign", 0), ("all", 1)] {
        let rule = rules.lines().find(|line| line.contains(comment)).unwrap();
        assert!(rule.contains(&format!("packets {count} ")), "{rules}");
    }
    assert!(!rules.contains("hook prerouting priority raw"), "{rules}");
}

/// Linux refuses new connections of the host, too, once its table is full.
#[test]
#[ignore = "needs root"]
fn a_guest_fills_only_a_part_of_the_connection_table() {
    let _outside = Outside::of_new_host();
    let (socket, host) = listener();
    let network = network();
    let setting = |name| {
        let text = fs::read_to_string(format!("/proc/sys/net/netfilter/{name}")).unwrap();
        text.trim().parse::<u32>().unwrap()
    };
    let limit = (setting("nf_conntrack_max") / 8).max(1024);
    send_datagram(&network, host, [1000, LISTENER], 1);
    assert_eq!(receive(&socket), Some((1, network.address.into())));
    for number in 0..limit + limit / 4 {
        let source = u16::try_from(2000 + number % 50_000).unwrap();
        let target = u16::try_from(7000 + number / 50_000).unwrap();
        send_datagram(&network, host, [source, target], 0);
    }
    let count = setting("nf_conntrack_count");
    assert!(count <= limit + limit / 100, "{count} of {limit}");
    assert!(count >= limit - limit / 100, "{count} of {limit}");
    // The table of the namespace is full, which affects only new connections.
    send_datagram(&network, host, [1001, LISTENER], 2);
    send_datagram(&network, host, [1000, LISTENER], 3);
    assert_eq!(receive(&socket), Some((3, network.address.into())));
    assert_eq!(receive(&socket), None);
}

/// The limit of Linux for ARP entries does not apply to permanent ones.
#[test]
#[ignore = "needs root"]
fn the_host_knows_the_mac_addresses_of_its_networks() {
    let _outside = Outside::of_new_host();
    let networks = [network(), network()];
    let show = |arguments: &[&str]| {
        let output = Command::new("ip").args(arguments).output().unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    let entries = show(&["neighbor", "show", "nud", "permanent"]);
    for network in &networks {
        let start = format!("{} dev kiln", network.address);
        let entry = entries.lines().find(|line| line.starts_with(&start));
        let entry = entry.unwrap_or_else(|| panic!("{entries}"));
        assert!(entry.contains("lladdr 02:6b:69:6c:6e:02"), "{entries}");
    }
    let links = show(&["-o", "link"]);
    let addresses = links.lines().filter(|line| line.contains(": kiln"));
    let addresses: Vec<_> = addresses
        .map(|line| line.split("link/ether ").nth(1).unwrap().split(' ').next())
        .collect();
    assert_eq!(addresses.len(), 2, "{links}");
    assert_ne!(addresses[0], addresses[1]);
}

#[test]
#[ignore = "needs a lab host"]
fn an_administrator_can_create_one_rule_for_all_networks() {
    let _outside = Outside::of_new_host();
    nft(SHARED_RULE);
    let before = host_rules();
    let output = run_script(
        spec(),
        "busybox nc 10.88.0.2 5000 </dev/null; busybox nslookup kiln.test 198.18.0.1",
    );
    assert!(output.contains(&format!("SEEN-AS {HOST}")), "{output}");
    assert!(output.contains("10.9.8.7"), "{output}");
    let network = network();
    assert_eq!(host_rules(), before);
    drop(network);
    nft("delete table ip kiln");
    wait_until_nothing_is_left();
}

/// Linux accepts 1,024 chains for each hook.
#[test]
#[ignore = "needs root"]
fn a_shared_rule_lifts_the_limit_of_networks() {
    let _outside = Outside::of_new_host();
    let chain = "{ type nat hook postrouting priority 0; }";
    let chains = (0..1023).map(|number| format!("add chain ip others c{number} {chain}\n"));
    let chains: String = chains.collect();
    nft(&format!("add table ip others\n{chains}{SHARED_RULE}"));
    let _networks = [network(), network()];
}

/// Creates more networks than Linux accepts chains for a hook, and prints the durations. They grow,
/// because Linux informs all namespaces of each new interface. In the process of the other tests,
/// the many open files would affect their VMs.
#[test]
#[ignore = "needs root"]
fn a_host_can_have_more_than_a_thousand_networks() {
    /// The number of networks whose time is printed.
    const SAMPLE: usize = 50;
    in_own_process(|| {
        let _outside = Outside::of_new_host();
        nft(SHARED_RULE);
        let maximum = getrlimit(Resource::Nofile).maximum;
        let limit = Rlimit {
            current: maximum,
            maximum,
        };
        setrlimit(Resource::Nofile, limit).unwrap();
        let (networks, times): (Vec<_>, Vec<_>) = (0..1200)
            .map(|_| {
                let start = Instant::now();
                (network(), start.elapsed())
            })
            .unzip();
        let median = |times: &[Duration]| {
            let mut times = times.to_vec();
            times.sort_unstable();
            times[times.len() / 2]
        };
        let first = median(&times[..SAMPLE]);
        let last = median(&times[times.len() - SAMPLE..]);
        println!("{} networks: first {first:?}, last {last:?}", times.len());
        // The last network works as well as the first one.
        let (socket, host) = listener();
        let newest = networks.last().unwrap();
        send_datagram(newest, host, [5001, LISTENER], 1);
        assert_eq!(receive(&socket), Some((1, newest.address.into())));
    });
}

#[test]
#[ignore = "needs root"]
fn a_removed_network_leaves_no_route_or_arp_entry() {
    let _outside = Outside::of_new_host();
    let networks: Vec<_> = (0..5).map(|_| network()).collect();
    drop(networks);
    wait_until_nothing_is_left();
    for arguments in [["route", "show"], ["neighbor", "show"]] {
        let output = Command::new("ip").args(arguments).output().unwrap();
        let output = String::from_utf8(output.stdout).unwrap();
        assert!(!output.contains("198.18."), "{output}");
    }
}
