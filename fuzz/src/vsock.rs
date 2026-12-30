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

/// The guest CID.
const CID: u32 = 3;

/// A host port with a listening program.
const HOST_PORT: u32 = 1;

/// The first port of host programs that connect to the guest.
const FIRST_PROGRAM_PORT: u32 = 1 << 30;

/// The number of ports at each end, which is small so that packets refer to the same connections.
const PORT_COUNT: u8 = 8;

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

/// Creates a packet, or a device-writable chain for one.
fn packet(bytes: &mut Unstructured<'_>) -> arbitrary::Result<Request> {
    if bytes.ratio(1, 4)? {
        return any_request(bytes);
    }
    let packet = Packet::arbitrary(bytes)?;
    let host_port = packet.program_port.map_or(HOST_PORT, |number| {
        FIRST_PROGRAM_PORT + u32::from(number % PORT_COUNT)
    });
    let size = u32::try_from(packet.data.len()).unwrap();
    let (allocated, forwarded) = packet.credit.unwrap_or((0x1000, 0));
    let mut content = Vec::new();
    content.extend(u64::from(CID).to_le_bytes());
    content.extend(2_u64.to_le_bytes());
    content.extend(u32::from(packet.guest_port % PORT_COUNT).to_le_bytes());
    content.extend(host_port.to_le_bytes());
    content.extend(packet.wrong_size.unwrap_or(size).to_le_bytes());
    // The type `VIRTIO_VSOCK_TYPE_STREAM`.
    content.extend(1_u16.to_le_bytes());
    content.extend(u16::from(packet.operation % 10).to_le_bytes());
    content.extend(u32::from(packet.flags).to_le_bytes());
    content.extend(allocated.to_le_bytes());
    content.extend(forwarded.to_le_bytes());
    content.extend(packet.data);
    Ok(Request { content, room: 0 })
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
    fn act(&mut self, _device: &Vsock, action: u8, content: &[u8]) {
        let index = usize::from(action >> 2);
        match action & 3 {
            0 => {
                if let Ok(mut stream) = UnixStream::connect(&self.socket) {
                    stream.set_nonblocking(true).unwrap();
                    // The device may have refused the connection already.
                    let port = index % usize::from(PORT_COUNT);
                    let _ = writeln!(stream, "CONNECT {port}");
                    self.connections.push(stream);
                }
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
            stream.set_nonblocking(true).unwrap();
            self.connections.push(stream);
        }
        let mut bytes = [0; 4096];
        for stream in &mut self.connections {
            while stream.read(&mut bytes).is_ok_and(|count| count > 0) {}
        }
    }
}

/// Sends arbitrary packets of a driver, while host programs connect to the guest, send data and
/// disconnect.
pub fn vsock(data: &[u8]) {
    let directory = TestDirectory::new("fuzz");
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
    let device = device.unwrap();
    let mut programs = Programs {
        socket,
        listener,
        connections: Vec::new(),
    };
    let input = &mut Unstructured::new(data);
    device_session::run(device, &worker, &mut programs, packet, input);
}
