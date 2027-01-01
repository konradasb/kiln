//! The TLS gateway, with an arbitrary client and an arbitrary VM.

mod connection;

use std::mem;
use std::net::Ipv4Addr;
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::{Duration, Instant};

use arbitrary::{Arbitrary, Result, Unstructured};
use kiln_test_files::TestDirectory;
use kiln_tls_gateway::{Gateway, VmPresence};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

use crate::reached::reached;
use connection::{Certificate, Connection, PIECE_SIZE, host_credentials};

/// The time in which sent data must arrive. The sockets are local.
const PATIENCE: Duration = Duration::from_secs(10);

/// The maximum time between two checks of a condition.
const PAUSE: Duration = Duration::from_millis(1);

/// The number of consecutive turns after which a gateway must wait for an event. A turn moves
/// 256 KiB, so the data of an input takes far fewer.
const MAX_TURNS: usize = 2000;

/// The maximum number of pieces with which a client fills the buffers between it and the VM. They
/// contain 16 MiB, which is more than the buffers hold. After the VM has closed the connection, the
/// gateway discards any amount of data.
const MAX_FILL_PIECES: usize = 256;

/// The actions of a client and its VM. Another client is connected at the same time.
#[derive(Arbitrary, Debug)]
struct Input<'data> {
    /// The certificate of the client.
    certificate: Certificate,
    /// Whether the actions include the handshake. Otherwise, a client with a valid certificate is
    /// already connected.
    has_handshake: bool,
    /// The actions.
    steps: Vec<Step<'data>>,
}

/// An action.
#[derive(Debug)]
enum Step<'data> {
    /// The client encrypts this number of bytes.
    Encrypt(Count),
    /// The client transmits this number of encrypted bytes, which can be a part of a record.
    Transmit(Count),
    /// The client transmits all encrypted bytes.
    TransmitAll,
    /// The client receives up to this number of encrypted bytes.
    ReceiveFromVm(Count),
    /// The VM sends this number of bytes.
    SendToClient(Count),
    /// The VM receives up to this number of bytes.
    ReceiveFromClient(Count),
    /// The client sends data until the gateway reads no more, or has discarded a lot.
    FillVm,
    /// The VM sends data until the gateway reads no more.
    FillClient,
    /// The client announces the end of its data.
    EndClient,
    /// The VM ends its data.
    EndVm,
    /// The VM closes the connection.
    CloseVm,
    /// The client changes one of its next encrypted bytes.
    Corrupt(u8, u8),
    /// The client inserts bytes before its next encrypted ones.
    Insert(&'data [u8]),
    /// The client ends its data without an announcement.
    ShutDownClient,
    /// The client closes the connection.
    CloseClient,
}

impl<'data> Arbitrary<'data> for Step<'data> {
    /// Chooses an action with one byte. The derived implementation takes four, and libFuzzer then
    /// needs much longer for a sequence of useful actions.
    fn arbitrary(bytes: &mut Unstructured<'data>) -> Result<Self> {
        Ok(match bytes.int_in_range(0..=14)? {
            0 => Self::Encrypt(bytes.arbitrary()?),
            1 => Self::TransmitAll,
            2 => Self::SendToClient(bytes.arbitrary()?),
            3 => Self::ReceiveFromClient(bytes.arbitrary()?),
            4 => Self::ReceiveFromVm(bytes.arbitrary()?),
            5 => Self::Transmit(bytes.arbitrary()?),
            6 => Self::EndClient,
            7 => Self::EndVm,
            8 => Self::CloseVm,
            9 => Self::CloseClient,
            10 => Self::ShutDownClient,
            11 => Self::Corrupt(bytes.arbitrary()?, bytes.arbitrary()?),
            12 => Self::FillVm,
            13 => Self::FillClient,
            _ => Self::Insert(bytes.arbitrary()?),
        })
    }
}

/// A number of bytes, from 1 to 63,488. One byte of the input is sufficient to fill a socket.
#[derive(Arbitrary, Clone, Copy, Debug)]
struct Count(u8);

impl Count {
    /// Returns the number.
    fn number(self) -> usize {
        let (exponent, rest) = (self.0 >> 4, usize::from(self.0 & 15));
        (16 + rest) << exponent >> 4
    }
}

/// A gateway and its VM.
struct Host {
    /// The gateway.
    gateway: Gateway,
    /// The API socket of the VM.
    listener: UnixListener,
    /// The connection with which the gateway detects the end of the VM.
    watch: UnixStream,
    /// Whether the handshake of the arbitrary client can still end after its last action.
    expects_late_client: bool,
}

impl Host {
    /// Starts a gateway.
    fn new(directory: &TestDirectory) -> Self {
        let socket = directory.join("api");
        let listener = UnixListener::bind(&socket).unwrap();
        let address = (Ipv4Addr::LOCALHOST, 0).into();
        let gateway = Gateway::open(address, host_credentials(), &socket).unwrap();
        let (watch, _) = listener.accept().unwrap();
        listener.set_nonblocking(true).unwrap();
        Self {
            gateway,
            listener,
            watch,
            expects_late_client: false,
        }
    }

    /// Lets the gateway handle all events, and accepts its connection for the client.
    fn serve(&mut self, connection: &mut Connection) {
        let mut turns = 0;
        while wait(
            &mut self.gateway.files().collect::<Vec<_>>(),
            Duration::ZERO,
        ) {
            assert_eq!(self.gateway.serve(), VmPresence::Present);
            turns += 1;
            assert!(turns < MAX_TURNS, "the gateway never waits");
        }
        if let Ok((vm, _)) = self.listener.accept() {
            if connection.vm.is_some() {
                let is_expected = mem::take(&mut self.expects_late_client);
                return assert!(is_expected, "an unknown client reaches the VM");
            }
            assert!(connection.is_permitted);
            vm.set_nonblocking(true).unwrap();
            connection.vm = Some(vm);
        }
    }

    /// Performs an action, and lets the gateway handle it.
    fn perform(&mut self, connection: &mut Connection, step: &Step<'_>) {
        match step {
            Step::FillVm => {
                for _ in 0..MAX_FILL_PIECES {
                    let sent = connection.to_vm.sent;
                    connection.encrypt(PIECE_SIZE);
                    connection.transmit(usize::MAX);
                    self.serve(connection);
                    if connection.to_vm.sent == sent || !connection.encrypted.is_empty() {
                        break;
                    }
                }
            }
            Step::FillClient => loop {
                let sent = connection.to_client.sent;
                connection.send_to_client(PIECE_SIZE);
                self.serve(connection);
                if connection.to_client.sent == sent {
                    break;
                }
            },
            _ => connection.perform(step),
        }
        self.serve(connection);
    }

    /// Waits until the gateway has removed the connection of a client that has reset it. A VM that
    /// does not receive its data must not prevent this. `others` is the number of other files.
    fn remove(&mut self, connection: &mut Connection, others: usize) {
        let started = Instant::now();
        while self.gateway.files().count() > others {
            assert!(started.elapsed() < PATIENCE, "a connection remains");
            wait(&mut self.gateway.files().collect::<Vec<_>>(), PAUSE);
            assert_eq!(self.gateway.serve(), VmPresence::Present);
            self.serve(connection);
        }
    }

    /// Transfers all data of a connection whose sides have followed the protocol.
    fn settle(&mut self, connection: &mut Connection) {
        let started = Instant::now();
        while !connection.is_settled() {
            assert!(started.elapsed() < PATIENCE, "data has not arrived");
            connection.transmit(usize::MAX);
            self.serve(connection);
            connection.receive_from_client(PIECE_SIZE);
            connection.receive_from_vm(PIECE_SIZE);
            self.serve(connection);
            if connection.is_settled() {
                break;
            }
            let client = connection.client.as_ref();
            let mut files: Vec<_> = self.gateway.files().collect();
            files.extend(client.map(|client| PollFd::new(client, PollFlags::IN)));
            wait(&mut files, PAUSE);
        }
    }
}

/// Waits for an event, and returns whether there is one.
fn wait(files: &mut [PollFd<'_>], timeout: Duration) -> bool {
    let timeout = Timespec::try_from(timeout).unwrap();
    loop {
        match poll(files, Some(&timeout)) {
            Ok(count) => return count > 0,
            // The timer signal of libFuzzer interrupts system calls.
            Err(error) => assert_eq!(error, Errno::INTR),
        }
    }
}

/// Connects an arbitrary client through the gateway. Only a client with a valid certificate reaches
/// the VM. Each side receives exactly what the other one has sent, and the gateway neither ends nor
/// stays busy without an event. Another client is not affected.
pub fn tls_gateway(data: &[u8]) {
    let Some(input) = crate::input::<Input<'_>>(data) else {
        return;
    };
    let directory = TestDirectory::new("fuzz");
    let mut host = Host::new(&directory);
    let mut other = Connection::new(&host.gateway, Certificate::Valid);
    host.settle(&mut other);

    let others = host.gateway.files().count();
    let mut connection = Connection::new(&host.gateway, input.certificate);
    if connection.is_permitted && !input.has_handshake {
        host.settle(&mut connection);
    }
    for step in &input.steps {
        host.perform(&mut connection, step);
    }
    if connection.vm.is_some() && connection.to_vm.sent > 0 {
        reached("a client with data for the VM");
    }
    if connection.is_intact {
        host.settle(&mut connection);
        reached("an intact connection");
    } else if connection.client.is_none() {
        host.remove(&mut connection, others);
    }

    host.expects_late_client = connection.is_permitted && connection.vm.is_none();
    other.encrypt(1000);
    other.send_to_client(1000);
    host.settle(&mut other);
    drop((connection, other));

    let Host {
        mut gateway,
        listener,
        watch,
        ..
    } = host;
    drop((listener, watch));
    let started = Instant::now();
    while gateway.serve() == VmPresence::Present {
        assert!(started.elapsed() < PATIENCE, "the gateway does not end");
        wait(&mut gateway.files().collect::<Vec<_>>(), PAUSE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Detects an action that never ends because the gateway discards all data.
    #[test]
    fn a_client_sends_a_limited_amount_to_a_closed_vm() {
        let directory = TestDirectory::new("fuzz");
        let mut host = Host::new(&directory);
        let mut connection = Connection::new(&host.gateway, Certificate::Valid);
        host.settle(&mut connection);
        for step in [Step::FillClient, Step::CloseVm, Step::FillVm] {
            host.perform(&mut connection, &step);
        }
        assert!(connection.client.is_some());
    }
}
