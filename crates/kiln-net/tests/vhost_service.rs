//! Queue pairs that alternate between Kiln and vhost-net, on a real tap device without a guest.
//!
//! Kiln marks the pages that it writes, and the kernel does not. The tests use this to find out
//! which side serves a queue.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]
#![expect(unsafe_code, reason = "a thread leaves the network of the others")]

use std::net::UdpSocket;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kiln_event_loop::Worker;
use kiln_net::{MacAddress, Network, NetworkLimits, NetworkSettings, Tap};
use kiln_vhost::VhostNet;
use kiln_virtio::DeviceUnderTest;
use rustix::thread::{UnshareFlags, unshare_unsafe};

/// The receive queue.
const RECEIVE: usize = 0;

/// The transmit queue.
const TRANSMIT: usize = 1;

/// The guest's address of the receive buffer, which has a page of its own.
const BUFFER: u64 = DeviceUnderTest::<Network>::DATA;

/// The guest's address of a frame to send.
const FRAME: u64 = BUFFER + 0x1000;

/// `VIRTIO_NET_F_MRG_RXBUF`.
const MERGEABLE_BUFFERS: u64 = 1 << 15;

/// The time limit for the change to the kernel.
const DEADLINE: Duration = Duration::from_secs(30);

/// The MAC address of the guest.
const GUEST: [u8; 6] = [2, 0, 0, 0, 0, 1];

/// The MAC address of the host.
const HOST: [u8; 6] = [2, 0, 0, 0, 0, 2];

/// The size of the headers of virtio, Ethernet, IPv4 and UDP.
const HEADERS: usize = 12 + 14 + 20 + 8;

/// The content of a datagram.
type Content = [u8; 100];

/// A device with vhost-net, and a program on the host.
struct Connection {
    /// The device and its driver.
    guest: DeviceUnderTest<Network>,
    /// The socket of the program, on port 5000.
    socket: UdpSocket,
}

impl Connection {
    /// Creates a tap device in a new network namespace, and starts a device on it.
    fn new() -> Self {
        // SAFETY: Only the network of this thread changes. Files, which would be unsafe, stay
        // shared.
        unsafe { unshare_unsafe(UnshareFlags::NEWNET) }.unwrap();
        for arguments in [
            "tuntap add tap0 mode tap vnet_hdr",
            "link set tap0 address 02:00:00:00:00:02 addrgenmode none up",
            "address add 10.200.0.1/24 dev tap0",
            "neighbour add 10.200.0.2 lladdr 02:00:00:00:00:01 dev tap0",
        ] {
            let status = Command::new("ip").args(arguments.split(' ')).status();
            assert!(status.unwrap().success(), "ip {arguments}");
        }
        let socket = UdpSocket::bind("10.200.0.1:5000").unwrap();
        socket.set_read_timeout(Some(DEADLINE)).unwrap();
        let settings = NetworkSettings {
            mac_address: MacAddress::new(GUEST).unwrap(),
            mtu: None,
        };
        let workers = vec![Arc::new(Worker::start("test").unwrap())];
        let link = Tap::open("tap0", 1).unwrap().into();
        let device = Network::new(workers, link, settings, NetworkLimits::default());
        let device = device.with_vhost(vec![VhostNet::open().unwrap()]).unwrap();
        let guest = DeviceUnderTest::start(device, MERGEABLE_BUFFERS);
        guest.memory.track_written_pages();
        wait_for_link();
        Self { guest, socket }
    }

    /// Sends a datagram to the guest.
    fn send_to_guest(&self, content: Content) {
        self.socket.send_to(&content, "10.200.0.2:6000").unwrap();
    }

    /// Waits until the guest has received a datagram with this content.
    fn wait_for_datagram(&mut self, content: Content) {
        let (_, size) = self.guest.answers(RECEIVE, 1)[0];
        assert_eq!(size, 154);
        let start = BUFFER + u64::try_from(HEADERS).unwrap();
        assert_eq!(self.guest.read(start, 100), content);
    }

    /// Sends a datagram to the guest, and checks its content. Returns whether Kiln has written it
    /// to the guest memory.
    fn receive(&mut self, content: Content) -> bool {
        self.guest.ask(RECEIVE, &[], &[(BUFFER, 0x1000)]);
        drop(self.guest.memory.take_written_pages());
        self.send_to_guest(content);
        self.wait_for_datagram(content);
        let page = usize::try_from(BUFFER / 0x1000).unwrap();
        let written = self.guest.memory.take_written_pages();
        written[0].pages[page / 64] & (1 << (page % 64)) != 0
    }

    /// Sends a datagram to the host, and checks its content.
    fn send(&mut self, content: Content) {
        let frame = frame_with(content);
        self.guest.write(FRAME, &frame);
        let size = u64::try_from(frame.len()).unwrap();
        self.guest.ask(TRANSMIT, &[(FRAME, size)], &[]);
        self.guest.answers(TRANSMIT, 1);
        let mut received = [0; 200];
        assert_eq!(self.socket.recv(&mut received).unwrap(), content.len());
        assert_eq!(received[..100], content);
    }

    /// Exchanges datagrams until the kernel serves the device.
    fn wait_for_kernel(&mut self) {
        let deadline = Instant::now() + DEADLINE;
        while self.receive([1; 100]) {
            assert!(Instant::now() < deadline, "the kernel does not start");
        }
        self.send([2; 100]);
    }
}

/// Waits until the host can send frames to the tap device. Linux enables the device a moment after
/// a program has opened it, and drops all frames until then.
fn wait_for_link() {
    let deadline = Instant::now() + DEADLINE;
    loop {
        let mut command = Command::new("ip");
        let output = command.args(["link", "show", "tap0"]).output().unwrap();
        if String::from_utf8(output.stdout)
            .unwrap()
            .contains(" state UP ")
        {
            return;
        }
        assert!(Instant::now() < deadline, "the tap device has no link");
    }
}

/// Returns a frame with a datagram for port 5000 of the host.
fn frame_with(content: Content) -> Vec<u8> {
    let mut address = vec![0x45, 0, 0, 128, 0, 0, 0, 0, 64, 17, 0, 0];
    address.extend([10, 200, 0, 2, 10, 200, 0, 1]);
    let words = address.chunks(2).map(|pair| [pair[0], pair[1]]);
    let sum: u32 = words.map(|pair| u32::from(u16::from_be_bytes(pair))).sum();
    let folded = u16::try_from((sum & 0xffff) + (sum >> 16)).unwrap();
    address[10..12].copy_from_slice(&(!folded).to_be_bytes());
    // The checksum of a UDP datagram is optional.
    let ports = [0x17, 0x70, 0x13, 0x88, 0, 108, 0, 0];
    let ethernet = [&HOST[..], &GUEST, &[8, 0]].concat();
    [&[0; 12][..], &ethernet, &address, &ports, &content].concat()
}

#[test]
#[ignore = "needs a lab host"]
fn the_kernel_stops_before_writes_are_recorded() {
    let mut connection = Connection::new();
    connection.wait_for_kernel();
    for round in 0..50 {
        connection.guest.device.suspend_vhost().unwrap();
        let is_recorded = connection.receive([round; 100]);
        assert!(is_recorded, "the kernel wrote after its stop");
        connection.send([round; 100]);
        connection.guest.device.resume_vhost();
        connection.wait_for_kernel();
    }
    assert!(!connection.guest.signal.is_broken());
}

#[test]
#[ignore = "needs a lab host"]
fn a_paused_device_continues_at_the_position_of_the_kernel() {
    let mut connection = Connection::new();
    connection.wait_for_kernel();
    // No frame has filled this buffer yet when the device stops.
    connection.guest.ask(RECEIVE, &[], &[(BUFFER, 0x1000)]);
    let queues = connection.guest.stop();
    let positions = queues.iter().map(|active| active.queue.state().unwrap());
    let positions: Vec<_> = positions.map(|state| state.position).collect();
    assert!(positions[RECEIVE] >= 1, "{positions:?}");
    assert_eq!(positions[TRANSMIT], 1);
    connection.send_to_guest([7; 100]);
    connection.guest.resume(queues);
    connection.wait_for_datagram([7; 100]);
    connection.wait_for_kernel();
}

#[test]
#[ignore = "needs a lab host"]
fn a_protocol_violation_in_the_kernel_breaks_the_device() {
    let mut connection = Connection::new();
    connection.wait_for_kernel();
    // The descriptor is not in the table.
    let driver = connection.guest.drivers.get_mut(TRANSMIT).unwrap();
    driver.make_available(0xfff).unwrap();
    connection.guest.notify(TRANSMIT);
    connection.guest.wait_until_broken();
    assert_eq!(connection.guest.stop().len(), 2);
}
