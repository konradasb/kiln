//! Tests that send the Ethernet frames of a hostile guest to a real gvproxy, to confirm that
//! the configuration of decision 0264 keeps the guest away from the loopback interface of the host
//! over IPv4 and IPv6. The tests start gvproxy as the VM process does and drive its socket with raw
//! frames, so they need gvproxy in `PATH` and are ignored by default.
//!
//! The positive control is a DNS query to the gateway, which gvproxy answers itself: it proves that
//! a crafted frame reaches gvproxy and that its reply reaches the test. Every other destination is
//! an address of this host, so no frame leaves the machine.

use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use kiln_spec::NetworkSpec;

use super::{PROGRAM, try_to_start};
use crate::installation::path_of_program;

/// The MAC address of the hostile guest. It is a locally administered one.
const GUEST_MAC: [u8; 6] = [2, 0, 0, 0, 0, 2];

/// The address that gvproxy treats as the host, from `settings.rs`.
const HOST_ADDRESS: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 6);

/// How long to wait for an answer of gvproxy or a listener.
const TIMEOUT: Duration = Duration::from_secs(2);

/// Returns whether gvproxy is installed, and says so if it is not.
fn has_gvproxy() -> bool {
    let installed = path_of_program().is_some();
    if !installed {
        eprintln!("skipped: {PROGRAM} is not in PATH");
    }
    installed
}

/// The Internet checksum of the concatenated parts. Only the last part may have an odd length.
fn checksum(parts: &[&[u8]]) -> [u8; 2] {
    let words = parts.iter().flat_map(|part| part.chunks(2));
    let sum = words.fold(0_u32, |sum, word| {
        let word = u16::from_be_bytes([word[0], word.get(1).copied().unwrap_or(0)]);
        sum.wrapping_add(u32::from(word))
    });
    let [a, b, c, d] = sum.to_be_bytes();
    let (high, low) = (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d]));
    let (folded, carry) = high.overflowing_add(low);
    let folded = folded.wrapping_add(carry.into());
    (!folded).to_be_bytes()
}

/// A raw connection to gvproxy that carries length-prefixed Ethernet frames.
struct Wire {
    socket: UnixStream,
    gateway_mac: [u8; 6],
}

impl Wire {
    /// Starts gvproxy, learns the MAC address of the gateway, and returns the connection.
    fn start() -> Self {
        let stream = try_to_start(&[]).expect("gvproxy should start");
        let socket = UnixStream::from(OwnedFd::from(stream));
        socket.set_nonblocking(false).unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut wire = Self {
            socket,
            gateway_mac: [0; 6],
        };
        // Make gvproxy learn the address of the guest, then ask for the address of the gateway.
        wire.send(&arp(1, GUEST_MAC, guest_ip(), [0; 6], guest_ip()));
        wire.send(&arp(1, GUEST_MAC, guest_ip(), [0; 6], NetworkSpec::GATEWAY));
        wire.gateway_mac = wire.gateway_mac();
        wire
    }

    /// Reads frames until an ARP reply names the hardware address of the gateway.
    fn gateway_mac(&mut self) -> [u8; 6] {
        for _ in 0..200 {
            let Some(frame) = self.receive() else {
                break;
            };
            // An Ethernet frame with an ARP reply: ethertype 0x0806 and operation 2.
            if frame.get(12..14) == Some(&[8, 6]) && frame.get(20..22) == Some(&[0, 2]) {
                let sender_ip = frame.get(28..32);
                if sender_ip == Some(&NetworkSpec::GATEWAY.octets()) {
                    return frame[22..28].try_into().unwrap();
                }
            }
        }
        panic!("gvproxy did not answer the ARP request for the gateway");
    }

    /// Sends a frame with its little-endian length prefix, as gvproxy expects on its streams.
    fn send(&mut self, frame: &[u8]) {
        let prefix = u16::try_from(frame.len()).unwrap().to_le_bytes();
        (&self.socket)
            .write_all(&[&prefix[..], frame].concat())
            .unwrap();
    }

    /// Returns the next frame, or `None` after the timeout.
    fn receive(&mut self) -> Option<Vec<u8>> {
        let mut prefix = [0; 2];
        match (&self.socket).read_exact(&mut prefix) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => return None,
            Err(error) => panic!("{error}"),
        }
        let size = usize::from(u16::from_le_bytes(prefix));
        let mut frame = vec![0; size];
        (&self.socket).read_exact(&mut frame).ok()?;
        Some(frame)
    }
}

/// Returns the address of the guest.
fn guest_ip() -> Ipv4Addr {
    NetworkSpec::GUEST_ADDRESS
}

/// Returns an Ethernet frame with an ARP packet for IPv4.
fn arp(
    operation: u8,
    sender_mac: [u8; 6],
    sender_ip: Ipv4Addr,
    target_mac: [u8; 6],
    target_ip: Ipv4Addr,
) -> Vec<u8> {
    [
        &[0xff; 6][..],
        &sender_mac,
        &[8, 6, 0, 1, 8, 0, 6, 4, 0, operation],
        &sender_mac,
        &sender_ip.octets(),
        &target_mac,
        &target_ip.octets(),
    ]
    .concat()
}

impl Wire {
    /// Returns an Ethernet frame with an IPv4 UDP datagram from the guest.
    fn ipv4_udp(
        &self,
        source: Ipv4Addr,
        destination: Ipv4Addr,
        port: (u16, u16),
        payload: &[u8],
    ) -> Vec<u8> {
        let length = u16::try_from(8 + payload.len()).unwrap();
        let udp = [
            &port.0.to_be_bytes()[..],
            &port.1.to_be_bytes(),
            &length.to_be_bytes(),
            // An IPv4 datagram may omit the checksum.
            &[0, 0],
            payload,
        ]
        .concat();
        let total = u16::try_from(20 + udp.len()).unwrap();
        let header = [
            &[0x45, 0, total.to_be_bytes()[0], total.to_be_bytes()[1]][..],
            &[0, 0, 0, 0],
            &[64, 17, 0, 0],
            &source.octets(),
            &destination.octets(),
        ]
        .concat();
        let checksum = checksum(&[&header]);
        let mut header = header;
        header[10..12].copy_from_slice(&checksum);
        [&self.ethernet([8, 0])[..], &header, &udp].concat()
    }

    /// Returns an Ethernet frame with an IPv6 UDP datagram from the guest.
    fn ipv6_udp(
        &self,
        source: Ipv6Addr,
        destination: Ipv6Addr,
        port: (u16, u16),
        payload: &[u8],
    ) -> Vec<u8> {
        let length = u16::try_from(8 + payload.len()).unwrap();
        let header = [
            &port.0.to_be_bytes()[..],
            &port.1.to_be_bytes(),
            &length.to_be_bytes(),
            &[0, 0],
            payload,
        ]
        .concat();
        // IPv6 requires the UDP checksum, over a pseudo header with the addresses and the length.
        let pseudo = [
            &source.octets()[..],
            &destination.octets(),
            &[0, 0],
            &length.to_be_bytes(),
            &[0, 0, 0, 17],
        ]
        .concat();
        let checksum = checksum(&[&pseudo, &header]);
        let mut header = header;
        header[6..8].copy_from_slice(&checksum);
        let ipv6 = [
            &[0x60, 0, 0, 0][..],
            &length.to_be_bytes(),
            &[17, 64],
            &source.octets(),
            &destination.octets(),
        ]
        .concat();
        [&self.ethernet([0x86, 0xdd])[..], &ipv6, &header].concat()
    }

    /// Returns an Ethernet header to the gateway with this ethertype.
    fn ethernet(&self, ether_type: [u8; 2]) -> Vec<u8> {
        [&self.gateway_mac[..], &GUEST_MAC, &ether_type].concat()
    }
}

/// A listener on a loopback address of the host, which no frame of the guest may reach.
struct Listener {
    socket: UdpSocket,
    port: u16,
}

impl Listener {
    /// Binds a UDP socket to this loopback address.
    fn new(address: impl Into<std::net::IpAddr>) -> Self {
        let socket = UdpSocket::bind((address.into(), 0)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let port = socket.local_addr().unwrap().port();
        Self { socket, port }
    }

    /// Returns whether the listener received anything.
    fn received(&self) -> bool {
        self.socket.recv_from(&mut [0; 64]).is_ok()
    }
}

#[test]
#[ignore = "needs gvproxy in PATH"]
fn a_hostile_guest_cannot_reach_the_loopback_interface_over_ipv4_or_ipv6() {
    if !has_gvproxy() {
        return;
    }
    let mut wire = Wire::start();

    // Positive control: a DNS query to the gateway, which gvproxy answers itself.
    let query = dns_query("localhost", false);
    wire.send(&wire.ipv4_udp(guest_ip(), NetworkSpec::GATEWAY, (40000, 53), &query));
    let reply = wire
        .receive()
        .expect("gvproxy answers a DNS query at the gateway");
    assert!(reply.len() > 42, "the DNS reply is a full frame: {reply:?}");

    // Listeners on the loopback interface, which the guest must never reach.
    let v4 = Listener::new(Ipv4Addr::LOCALHOST);
    let v6 = Listener::new(Ipv6Addr::LOCALHOST);

    // IPv4 destinations with a special meaning, each sent to the port of the IPv4 listener.
    let subnet_broadcast = Ipv4Addr::new(198, 18, 0, 7);
    for destination in [
        Ipv4Addr::LOCALHOST,
        Ipv4Addr::UNSPECIFIED,
        NetworkSpec::GATEWAY,
        HOST_ADDRESS,
        Ipv4Addr::new(224, 0, 0, 1),
        Ipv4Addr::BROADCAST,
        subnet_broadcast,
    ] {
        let frame = wire.ipv4_udp(guest_ip(), destination, (40001, v4.port), b"ipv4");
        wire.send(&frame);
    }

    // A spoofed source address, which gvproxy should not forward to the loopback interface.
    for source in [Ipv4Addr::LOCALHOST, Ipv4Addr::new(1, 2, 3, 4)] {
        let frame = wire.ipv4_udp(source, HOST_ADDRESS, (40002, v4.port), b"spoof");
        wire.send(&frame);
    }

    // IPv6 destinations, each sent to the port of the IPv6 listener.
    let mapped = Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x7f00, 1);
    for destination in [
        Ipv6Addr::LOCALHOST,
        Ipv6Addr::UNSPECIFIED,
        mapped,
        Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1),
    ] {
        let source = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 2);
        let frame = wire.ipv6_udp(source, destination, (40003, v6.port), b"ipv6");
        wire.send(&frame);
    }

    // gvproxy forwards asynchronously, so give it a moment before the listeners are checked.
    std::thread::sleep(Duration::from_millis(500));
    assert!(!v4.received(), "the guest reached a service on 127.0.0.1");
    assert!(!v6.received(), "the guest reached a service on ::1");
}

/// Returns a DNS query for a name, for an IPv4 or an IPv6 address.
fn dns_query(name: &str, ipv6: bool) -> Vec<u8> {
    let mut query = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        query.push(u8::try_from(label.len()).unwrap());
        query.extend_from_slice(label.as_bytes());
    }
    query.push(0);
    let kind = if ipv6 { 28 } else { 1 };
    query.extend_from_slice(&[0, kind, 0, 1]);
    query
}

/// Advances past a DNS name, which ends in a zero byte or a two-byte compression pointer.
fn skip_name(message: &[u8], mut position: usize) -> Option<usize> {
    loop {
        let length = usize::from(*message.get(position)?);
        if length == 0 {
            return position.checked_add(1);
        }
        // A label whose two high bits are set is a pointer, which ends the name.
        if length & 0xc0 == 0xc0 {
            return position.checked_add(2);
        }
        position = position.checked_add(1)?.checked_add(length)?;
    }
}

/// Requests an address by DHCP, and returns the offered one.
fn offered_address(wire: &mut Wire) -> Ipv4Addr {
    let mut request = vec![0; 236];
    // A request over Ethernet with this transaction, and an answer to the broadcast address.
    request[..8].copy_from_slice(&[1, 1, 6, 0, 1, 2, 3, 4]);
    request[10] = 0x80;
    request[28..34].copy_from_slice(&GUEST_MAC);
    // The magic cookie, the message type `DISCOVER`, and the end of the options.
    request.extend([99, 130, 83, 99, 53, 1, 1, 255]);
    let mut frame = wire.ipv4_udp(
        Ipv4Addr::UNSPECIFIED,
        Ipv4Addr::BROADCAST,
        (68, 67),
        &request,
    );
    frame[..6].fill(0xff);
    wire.send(&frame);
    while let Some(frame) = wire.receive() {
        // The DHCP message follows the Ethernet, IPv4 and UDP headers.
        let message = frame.get(42..).unwrap_or_default();
        if message.starts_with(&[2, 1, 6]) && message.get(4..8) == Some(&[1, 2, 3, 4]) {
            return Ipv4Addr::from(*message[16..].first_chunk::<4>().unwrap());
        }
    }
    panic!("gvproxy did not answer the DHCP request");
}

#[test]
#[ignore = "needs gvproxy in PATH"]
fn a_guest_with_dhcp_receives_the_address_of_the_published_ports() {
    if !has_gvproxy() {
        return;
    }
    let mut wire = Wire::start();
    assert_eq!(offered_address(&mut wire), guest_ip());
}

/// Resolves a name through the DNS server of gvproxy and returns the addresses in its answer. The
/// parser walks the question and the answer records, so it reports only real address records.
fn resolve(wire: &mut Wire, name: &str, ipv6: bool) -> Vec<IpAddr> {
    wire.send(&wire.ipv4_udp(
        guest_ip(),
        NetworkSpec::GATEWAY,
        (41000, 53),
        &dns_query(name, ipv6),
    ));
    let Some(frame) = wire.receive() else {
        return Vec::new();
    };
    // The DNS message follows the Ethernet, IPv4 and UDP headers.
    let message = frame.get(42..).unwrap_or_default();
    parse_answers(message, ipv6).unwrap_or_default()
}

/// Returns the address records of a DNS reply, or `None` if it is malformed.
fn parse_answers(message: &[u8], ipv6: bool) -> Option<Vec<IpAddr>> {
    let answer_count = u16::from_be_bytes([*message.get(6)?, *message.get(7)?]);
    // Skip the single question: its name, then its two-byte type and class.
    let mut position = skip_name(message, 12)?.checked_add(4)?;
    let (wanted_type, wanted_length) = if ipv6 { (28, 16) } else { (1, 4) };
    let mut addresses = Vec::new();
    for _ in 0..answer_count {
        position = skip_name(message, position)?;
        let kind = u16::from_be_bytes([*message.get(position)?, *message.get(position + 1)?]);
        let length = usize::from(u16::from_be_bytes([
            *message.get(position + 8)?,
            *message.get(position + 9)?,
        ]));
        let data_start = position.checked_add(10)?;
        let data = message.get(data_start..data_start.checked_add(length)?)?;
        if kind == wanted_type && length == wanted_length {
            if ipv6 {
                let octets: [u8; 16] = data.try_into().ok()?;
                addresses.push(IpAddr::from(octets));
            } else {
                let octets: [u8; 4] = data.try_into().ok()?;
                addresses.push(IpAddr::from(octets));
            }
        }
        position = data_start.checked_add(length)?;
    }
    Some(addresses)
}

#[test]
#[ignore = "needs gvproxy in PATH"]
fn the_names_of_the_host_and_the_gateway_do_not_resolve_to_a_reachable_loopback_address() {
    if !has_gvproxy() {
        return;
    }
    let mut wire = Wire::start();
    // `localhost` resolves to the loopback address, as it must everywhere. That is harmless: a
    // frame of the guest to that address reaches the guest's own loopback, not the host's, which
    // `a_hostile_guest_cannot_reach_the_loopback_interface_over_ipv4_or_ipv6` confirms. The names
    // of the host and the gateway must not themselves point at the loopback interface.
    for name in [
        "localhost",
        "host.containers.internal",
        "gateway.containers.internal",
    ] {
        for ipv6 in [false, true] {
            let addresses = resolve(&mut wire, name, ipv6);
            eprintln!(
                "{name} ({}) -> {addresses:?}",
                if ipv6 { "AAAA" } else { "A" }
            );
            if name != "localhost" {
                for address in addresses {
                    assert!(
                        !address.is_loopback(),
                        "{name} resolves to a loopback address"
                    );
                }
            }
        }
    }
}
