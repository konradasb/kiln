//! A simulated vsock driver, and host programs that communicate with it.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use kiln_confinement::ThreadKind;
use kiln_test_files::TestDirectory;
use kiln_units::GuestAddress;
use kiln_virtio::{DeviceUnderTest, SessionOrigin};

use crate::packet::{Credit, Header, Operation, Ports};
use crate::*;

pub(super) const CID: u32 = 7;

/// The host port that is mapped to the socket `host` in the [`Directory`].
pub(super) const MAPPED_PORT: u32 = 5000;

pub(super) const RECEIVE_QUEUE: usize = 0;
pub(super) const TRANSMIT_QUEUE: usize = 1;
pub(super) const EVENT_QUEUE: usize = 2;

const DATA: u64 = DeviceUnderTest::<Vsock>::DATA;

/// The number of receive buffers. Each has a size of `BUFFER_SIZE`.
pub(super) const ROOM_COUNT: u64 = 32;
const BUFFER_SIZE: u64 = 0x2000;
const HEADER: u64 = 44;

/// The address of the transmit buffers.
const OUTGOING: u64 = DATA + ROOM_COUNT * BUFFER_SIZE;
const OUTGOING_COUNT: u64 = 32;

/// The address of the event buffer.
pub(super) const EVENT: u64 = OUTGOING + OUTGOING_COUNT * BUFFER_SIZE;

/// A temporary directory for sockets, which is removed after the test.
pub(super) struct Directory(TestDirectory);

impl Directory {
    pub(super) fn new() -> Self {
        Self(TestDirectory::new("vsock"))
    }

    pub(super) fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    pub(super) fn settings(&self) -> VsockSettings {
        VsockSettings {
            guest_cid: GuestCid::new(CID).unwrap(),
            host_ports: BTreeMap::from([(MAPPED_PORT, self.path("host"))]),
            descriptors: GuestDescriptors::of_limit(None),
        }
    }

    /// Creates the socket of the device.
    pub(super) fn listen(&self) -> Result<VsockSocket, ListenError> {
        VsockSocket::listen(&self.path("guest"))
    }

    /// Connects as a host program, and requests a guest port.
    pub(super) fn connect(&self, port: u32) -> HostProgram {
        let mut program = HostProgram::connect(&self.path("guest"));
        program.send(format!("connect {port}\n").as_bytes());
        program
    }
}

/// A host program.
pub(super) struct HostProgram(pub(super) BufReader<UnixStream>);

impl HostProgram {
    pub(super) fn connect(path: &Path) -> Self {
        loop {
            match UnixStream::connect(path) {
                // On macOS, a program does not wait for a place in the queue of the device.
                Err(error) if error.kind() == ErrorKind::ConnectionRefused => thread::yield_now(),
                stream => return Self::new(stream.unwrap()),
            }
        }
    }

    pub(super) fn new(stream: UnixStream) -> Self {
        let timeout = Some(Duration::from_secs(10));
        // macOS refuses this once the device has closed the connection.
        let _ = stream.set_read_timeout(timeout);
        Self(BufReader::new(stream))
    }

    pub(super) fn send(&mut self, bytes: &[u8]) {
        self.0.get_mut().write_all(bytes).unwrap();
    }

    pub(super) fn line(&mut self) -> String {
        let mut line = String::new();
        self.0.read_line(&mut line).unwrap();
        line
    }
}

/// A packet from the device.
#[derive(Debug)]
pub(super) struct Packet {
    pub(super) header: Header,
    pub(super) data: Vec<u8>,
}

impl Packet {
    pub(super) fn operation(&self) -> Operation {
        self.header.operation().unwrap()
    }
}

/// The simulated driver.
pub(super) struct Guest {
    pub(super) device: DeviceUnderTest<Vsock>,
    /// The addresses of the available receive buffers, by descriptor index.
    rooms: BTreeMap<u32, u64>,
    /// The received packets that the test has not taken yet.
    arrived: VecDeque<Packet>,
    /// The number of sent packets.
    sent: u64,
    /// The credit that the driver announces.
    pub(super) credit: Credit,
}

impl Guest {
    /// Returns the exit code that this guest has reported.
    pub(super) fn reported_exit_code(&self) -> Option<u8> {
        self.device.device.reported_exit_code()
    }

    /// Returns the counters of the device.
    pub(super) fn activity(&self) -> VsockActivity {
        self.device.device.activity()
    }

    pub(super) fn start(directory: &Directory) -> Self {
        Self::start_as(SessionOrigin::NewDriver, directory)
    }

    pub(super) fn start_as(origin: SessionOrigin, directory: &Directory) -> Self {
        let worker = Worker::start_with_host_sockets(ThreadKind::Worker, "test").unwrap();
        Self::start_in(Arc::new(worker), origin, directory)
    }

    /// Starts the device in a worker.
    pub(super) fn start_in(
        worker: Arc<Worker>,
        origin: SessionOrigin,
        directory: &Directory,
    ) -> Self {
        Self::start_with(worker, origin, directory, directory.settings())
    }

    /// Starts the device with these settings.
    pub(super) fn start_with(
        worker: Arc<Worker>,
        origin: SessionOrigin,
        directory: &Directory,
        settings: VsockSettings,
    ) -> Self {
        let vsock = Vsock::new(worker, directory.listen().unwrap(), settings);
        let vsock = vsock.unwrap();
        let mut guest = Self {
            device: DeviceUnderTest::start_as(origin, vsock, 0),
            rooms: BTreeMap::new(),
            arrived: VecDeque::new(),
            sent: 0,
            credit: Credit {
                allocated: 1 << 18,
                forwarded: 0,
            },
        };
        for index in 0..ROOM_COUNT {
            guest.make_room(DATA + index * BUFFER_SIZE);
        }
        guest
    }

    /// Passes a connection to the device, and returns the program at its other end.
    pub(super) fn pass_host_program(&self, greeting: &[u8]) -> HostProgram {
        let (near, far) = UnixStream::pair().unwrap();
        near.set_nonblocking(true).unwrap();
        self.device.device.add_host_program(near, greeting);
        HostProgram::new(far)
    }

    fn make_room(&mut self, address: u64) {
        // The header spans two descriptors.
        let buffers = [(address, 20), (address + 20, BUFFER_SIZE - 20)];
        let head = self.device.ask(RECEIVE_QUEUE, &[], &buffers);
        self.rooms.insert(head.into(), address);
    }

    /// Waits for the next packet.
    pub(super) fn packet(&mut self) -> Packet {
        if self.arrived.is_empty() {
            let answers = self.device.answers(RECEIVE_QUEUE, 1);
            self.collect(answers);
        }
        self.arrived.pop_front().unwrap()
    }

    /// Returns the next packet without waiting.
    pub(super) fn packet_so_far(&mut self) -> Option<Packet> {
        let answers = self.device.drivers[RECEIVE_QUEUE].take_used().unwrap();
        self.collect(answers);
        self.arrived.pop_front()
    }

    /// Reads packets from used buffers, and makes these buffers available again.
    fn collect(&mut self, answers: Vec<(u32, u32)>) {
        for (head, written) in answers {
            let address = self.rooms.remove(&head).unwrap();
            let memory = &self.device.memory;
            let header: Header = memory.read(GuestAddress::new(address)).unwrap();
            let size = usize::try_from(header.size).unwrap();
            assert_eq!(usize::try_from(written).unwrap(), size + 44);
            let data = self.device.read(address + HEADER, size);
            self.arrived.push_back(Packet { header, data });
            self.make_room(address);
        }
    }

    /// Waits for the next packet, which must have this operation and no data.
    pub(super) fn expect(&mut self, operation: Operation) -> Header {
        let packet = self.packet();
        assert_eq!(packet.operation(), operation, "{packet:?}");
        assert_eq!(packet.data, b"");
        packet.header
    }

    /// Asserts that no packet arrives within 20 ms.
    pub(super) fn expect_nothing(&mut self) {
        thread::sleep(Duration::from_millis(20));
        let packet = self.packet_so_far();
        assert!(packet.is_none(), "{packet:?}");
    }

    pub(super) fn send(&mut self, ports: Ports, operation: Operation) {
        self.send_with(ports, operation, 0, &[]);
    }

    pub(super) fn send_data(&mut self, ports: Ports, data: &[u8]) {
        self.send_with(ports, Operation::Data, 0, data);
    }

    /// Sends data that the host program does not read, until a part remains in the buffer of the
    /// device. Returns the sizes of the data and of the part in the socket.
    pub(super) fn send_more_than_the_socket_accepts(&mut self, ports: Ports) -> (u32, u32) {
        let mut sent = 0;
        loop {
            self.send_data(ports, &[3; 0x1000]);
            sent += 0x1000;
            self.send(ports, Operation::CreditRequest);
            let forwarded = self.packet().header.credit().forwarded;
            if forwarded < sent {
                return (sent, forwarded);
            }
        }
    }

    pub(super) fn send_with(
        &mut self,
        ports: Ports,
        operation: Operation,
        flags: u32,
        data: &[u8],
    ) {
        self.queue_with(ports, operation, flags, data);
        self.device.answers(TRANSMIT_QUEUE, 1);
    }

    /// Sends a packet without waiting.
    pub(super) fn queue(&mut self, ports: Ports, operation: Operation, data: &[u8]) {
        self.queue_with(ports, operation, 0, data);
    }

    fn queue_with(&mut self, ports: Ports, operation: Operation, flags: u32, data: &[u8]) {
        let header = Header::from_guest(CID, ports, operation)
            .with_content(flags, u32::try_from(data.len()).unwrap())
            .with_credit(self.credit);
        self.queue_raw(header.as_bytes(), data);
    }

    /// Sends arbitrary bytes, and waits until the device has processed them.
    pub(super) fn send_raw(&mut self, header: &[u8], data: &[u8]) {
        self.queue_raw(header, data);
        self.device.answers(TRANSMIT_QUEUE, 1);
    }

    /// Sends arbitrary bytes without waiting.
    pub(super) fn queue_raw(&mut self, header: &[u8], data: &[u8]) {
        let address = OUTGOING + (self.sent % OUTGOING_COUNT) * BUFFER_SIZE;
        self.sent += 1;
        self.device.write(address, &[header, data].concat());
        let size = u64::try_from(header.len() + data.len()).unwrap();
        self.device.ask(TRANSMIT_QUEUE, &[(address, size)], &[]);
    }

    /// Accepts the connection request of a host program.
    pub(super) fn accept(&mut self) -> Ports {
        let ports = self.expect(Operation::Request).ports_to_guest();
        self.send(ports, Operation::Response);
        ports
    }

    /// Provides a buffer for an event.
    pub(super) fn add_event_buffer(&mut self) {
        self.device.ask(EVENT_QUEUE, &[], &[(EVENT, 8)]);
    }

    /// Waits for an event.
    pub(super) fn event(&mut self) -> Vec<u8> {
        let written = self.device.answers(EVENT_QUEUE, 1)[0].1;
        self.device.read(EVENT, usize::try_from(written).unwrap())
    }
}
