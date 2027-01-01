//! The vsock device.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;

use arbitrary::{Arbitrary, Unstructured};
use kiln_event_loop::Worker;
use kiln_test_files::TestDirectory;
use kiln_unix_socket::GuestDescriptors;
use kiln_vsock::{GuestCid, Vsock, VsockSettings, VsockSocket};

use crate::device_session::{self, HostSide, Request, any_request};
use crate::reached::reached;

/// The guest CID.
const CID: u32 = 3;

/// A host port with a listening program.
const HOST_PORT: u32 = 1;

/// The first port of host programs that connect to the guest. After a restore, the device starts at
/// a random port instead, but not in a libFuzzer program.
const FIRST_PROGRAM_PORT: u32 = 1 << 30;

/// The number of guest ports, which is small so that packets refer to the same connections.
const GUEST_PORT_COUNT: u8 = 2;

/// The number of ports of host programs.
const PROGRAM_PORT_COUNT: u8 = 4;

/// The operations of half of the packets. Most packets of a real guest contain data.
const USUAL_OPERATIONS: [u16; 10] = [
    DATA, DATA, REQUEST, RESPONSE, SHUTDOWN, DATA, DATA, REQUEST, DATA, RESET,
];

/// `VIRTIO_VSOCK_OP_REQUEST`.
const REQUEST: u16 = 1;

/// `VIRTIO_VSOCK_OP_RESPONSE`.
const RESPONSE: u16 = 2;

/// `VIRTIO_VSOCK_OP_RST`.
const RESET: u16 = 3;

/// `VIRTIO_VSOCK_OP_SHUTDOWN`.
const SHUTDOWN: u16 = 4;

/// `VIRTIO_VSOCK_OP_RW`.
const DATA: u16 = 5;

/// The size of the device-writable buffers after a packet. The device uses them only if the driver
/// adds the chain to the receive queue.
const ROOM: u32 = 0x1000;

/// A valid or almost valid packet.
#[derive(Arbitrary, Debug)]
struct Packet {
    /// The guest port.
    guest_port: u8,
    /// The host port, if a host program opened the connection.
    program_port: Option<u8>,
    /// The operation.
    operation: u8,
    /// The flags.
    flags: u8,
    /// The length field, if it is not the length of the data.
    wrong_size: Option<u32>,
    /// The buffer size of the guest, and the number of bytes that the guest has consumed.
    credit: Option<(u32, u32)>,
    /// The data.
    data: Vec<u8>,
}

impl Packet {
    /// Returns the number of the operation.
    fn operation(&self) -> u16 {
        let (group, number) = (self.operation / 10, self.operation % 10);
        if group % 2 == 1 {
            USUAL_OPERATIONS[usize::from(number)]
        } else {
            number.into()
        }
    }

    /// Returns the bytes of the packet.
    fn bytes(self) -> Vec<u8> {
        let host_port = self.program_port.map_or(HOST_PORT, |number| {
            FIRST_PROGRAM_PORT + u32::from(number % PROGRAM_PORT_COUNT)
        });
        let size = u32::try_from(self.data.len()).unwrap();
        let (allocated, forwarded) = self.credit.unwrap_or((0x1000, 0));
        let mut bytes = Vec::new();
        bytes.extend(u64::from(CID).to_le_bytes());
        bytes.extend(2_u64.to_le_bytes());
        bytes.extend(u32::from(self.guest_port % GUEST_PORT_COUNT).to_le_bytes());
        bytes.extend(host_port.to_le_bytes());
        bytes.extend(self.wrong_size.unwrap_or(size).to_le_bytes());
        // The type `VIRTIO_VSOCK_TYPE_STREAM`.
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(self.operation().to_le_bytes());
        bytes.extend(u32::from(self.flags).to_le_bytes());
        bytes.extend(allocated.to_le_bytes());
        bytes.extend(forwarded.to_le_bytes());
        bytes.extend(self.data);
        bytes
    }
}

/// Creates a packet, or a device-writable chain for one.
fn packet(bytes: &mut Unstructured<'_>) -> arbitrary::Result<Request> {
    if bytes.ratio(1, 4)? {
        return any_request(bytes);
    }
    let packet = Packet::arbitrary(bytes)?;
    Ok(Request {
        room: if packet.wrong_size.is_none() { ROOM } else { 0 },
        content: packet.bytes(),
    })
}

/// The host programs.
struct Programs {
    /// The socket for connections to the guest.
    socket: PathBuf,
    /// The listener for connections from the guest.
    listener: UnixListener,
    /// The open connections.
    connections: Vec<UnixStream>,
}

impl HostSide<Vsock> for Programs {
    fn act(&mut self, device: &Vsock, action: u8, content: &[u8]) {
        let index = usize::from(action >> 2);
        match action & 3 {
            0 => {
                if let Ok(mut stream) = UnixStream::connect(&self.socket) {
                    stream.set_nonblocking(true).unwrap();
                    // The device may have refused the connection already.
                    let port = index % usize::from(GUEST_PORT_COUNT);
                    let _ = writeln!(stream, "connect {port}");
                    self.connections.push(stream);
                }
            }
            1 if index % 2 == 1 => {
                // Another process has accepted this connection, and passes it to the device.
                let (near, far) = UnixStream::pair().unwrap();
                near.set_nonblocking(true).unwrap();
                far.set_nonblocking(true).unwrap();
                device.add_host_program(near, content);
                self.connections.push(far);
            }
            1 => {
                if let Ok(stream) = UnixStream::connect(&self.socket) {
                    stream.set_nonblocking(true).unwrap();
                    self.connections.push(stream);
                }
            }
            2 => {
                if let Some(stream) = self.connections.get_mut(index) {
                    let _ = stream.write(content);
                }
            }
            _ => {
                if index < self.connections.len() {
                    self.connections.remove(index);
                }
            }
        }
    }

    fn take(&mut self) {
        while let Ok((stream, _)) = self.listener.accept() {
            reached("a connection of the guest");
            stream.set_nonblocking(true).unwrap();
            self.connections.push(stream);
        }
        let mut bytes = [0; 4096];
        for stream in &mut self.connections {
            while stream.read(&mut bytes).is_ok_and(|count| count > 0) {
                reached("data of the guest");
            }
        }
    }
}

/// Creates a device whose sockets are in this directory, and its host programs.
fn device_in(directory: &TestDirectory) -> (Arc<Worker>, Vsock, Programs) {
    let host = directory.join("host");
    let listener = UnixListener::bind(&host).unwrap();
    listener.set_nonblocking(true).unwrap();
    let socket = directory.join("guest");
    let settings = VsockSettings {
        guest_cid: GuestCid::new(CID).unwrap(),
        host_ports: BTreeMap::from([(HOST_PORT, host)]),
        descriptors: GuestDescriptors::of_limit(None),
    };
    let worker = Arc::new(Worker::stepped().unwrap());
    let device = Vsock::new(
        Arc::clone(&worker),
        VsockSocket::listen(&socket).unwrap(),
        settings,
    );
    let programs = Programs {
        socket,
        listener,
        connections: Vec::new(),
    };
    (worker, device.unwrap(), programs)
}

/// Sends arbitrary packets of a driver, while host programs connect to the guest, send data and
/// disconnect.
pub fn vsock(data: &[u8]) {
    let directory = TestDirectory::new("fuzz");
    let (worker, device, mut programs) = device_in(&directory);
    let input = &mut Unstructured::new(data);
    device_session::run(device, &worker, &mut programs, packet, input);
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use kiln_event_loop::Step;
    use kiln_virtio::{Device, DeviceUnderTest, SessionOrigin};

    use super::*;

    /// Detects a target whose host programs are all refused.
    #[test]
    fn a_host_program_reaches_the_guest() {
        connect(SessionOrigin::NewDriver);
    }

    /// Detects ports that the packets of the driver never match. Without `cfg(fuzzing)`, the port
    /// after a restore is random.
    #[cfg(fuzzing)]
    #[test]
    fn a_host_program_reaches_a_restored_guest() {
        connect(SessionOrigin::Resumed);
    }

    /// Connects a host program to a program in the guest.
    fn connect(origin: SessionOrigin) {
        const START: u64 = DeviceUnderTest::<Vsock>::DATA;
        const HEADER_SIZE: u64 = 44;
        let directory = TestDirectory::new("fuzz");
        let (worker, device, mut programs) = device_in(&directory);
        let settle = || while worker.step(Duration::ZERO) != Step::Idle {};
        let mut session = DeviceUnderTest::start_as(origin, device, 0);
        // After a restore, the device sends an event, and waits until the driver has processed it
        // and provides another buffer.
        for _ in 0..2 {
            session.ask(2, &[], &[(START + 0x2000, 4)]);
            settle();
        }
        programs.act(&session.device, 0, &[]);
        // The device reads the request once the driver has room for the packet.
        session.ask(0, &[], &[(START + 0x1000, 0x1000)]);
        settle();
        assert_eq!(session.device.activity().begun_by_host, 1);

        let response = Packet {
            guest_port: 0,
            program_port: Some(0),
            operation: RESPONSE.try_into().unwrap(),
            flags: 0,
            wrong_size: None,
            credit: None,
            data: Vec::new(),
        };
        session.write(START, &response.bytes());
        session.ask(1, &[(START, HEADER_SIZE)], &[]);
        settle();
        let mut reply = [0; 10];
        programs.connections[0].read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"connected\n");
        let mut queues = session.device.stop();
        settle();
        assert!(queues.wait(Duration::ZERO).is_some());
    }
}
