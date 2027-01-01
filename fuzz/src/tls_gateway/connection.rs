//! A client of the gateway, and the VM's end of its connection.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::OnceLock;
use std::time::Duration;

use arbitrary::{Arbitrary, Result, Unstructured};
use kiln_test_files::TestDirectory;
use kiln_tls::{HostCredentials, TestAuthority, TestIdentity};
use kiln_tls_gateway::Gateway;
use rustix::net::sockopt::{set_socket_linger, set_socket_recv_buffer_size};
use rustls::ClientConnection;

use super::Step;

/// The maximum size of one read.
pub(super) const PIECE_SIZE: usize = 1 << 16;

/// The certificate of a client.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Certificate {
    /// The gateway accepts the certificate.
    Valid,
    /// The client has none.
    Missing,
    /// Another authority has signed the certificate.
    Foreign,
}

impl Arbitrary<'_> for Certificate {
    fn arbitrary(bytes: &mut Unstructured<'_>) -> Result<Self> {
        Ok(match bytes.int_in_range(0..=7)? {
            0..6 => Self::Valid,
            6 => Self::Missing,
            _ => Self::Foreign,
        })
    }
}

/// The certificates, whose creation takes longer than most inputs.
struct Identities {
    /// The authority that the gateway trusts.
    authority: TestAuthority,
    /// The credentials of the gateway.
    host: HostCredentials,
    /// The certificate of a client that the gateway accepts.
    valid: TestIdentity,
    /// The certificate of a client that the gateway refuses.
    foreign: TestIdentity,
    /// The files with the credentials of the gateway, which have no other path than that of their
    /// descriptor. Static values are never dropped, so a directory would remain after the process.
    _files: Vec<File>,
}

/// Returns the certificates for all inputs.
fn identities() -> &'static Identities {
    static IDENTITIES: OnceLock<Identities> = OnceLock::new();
    IDENTITIES.get_or_init(|| {
        let directory = TestDirectory::new("fuzz");
        let authority = TestAuthority::default();
        let mut host = authority.write_host_credentials(&directory);
        let paths = [
            &mut host.certificate,
            &mut host.key,
            &mut host.client_authority,
        ];
        let files = paths.map(|path| {
            let file = File::open(&path).unwrap();
            *path = format!("/dev/fd/{}", file.as_raw_fd()).into();
            file
        });
        Identities {
            host,
            valid: authority.sign(),
            foreign: TestAuthority::default().sign(),
            authority,
            _files: files.into(),
        }
    })
}

/// Returns the credentials of the gateway.
pub(super) fn host_credentials() -> &'static HostCredentials {
    &identities().host
}

/// Data in one direction. Adjacent bytes differ, so lost and repeated pieces are detected.
#[derive(Debug, Default)]
pub(super) struct Flow {
    /// The number of bytes that one side has sent.
    pub(super) sent: usize,
    /// The number of bytes that the other side has received.
    received: usize,
}

impl Flow {
    /// Returns the next bytes to send.
    fn next(&self, count: usize) -> Vec<u8> {
        (self.sent..self.sent + count).map(byte_at).collect()
    }

    /// Checks received bytes.
    fn receive(&mut self, bytes: &[u8]) {
        let positions = self.received..self.received + bytes.len();
        assert!(positions.end <= self.sent, "more data than was sent");
        assert!(positions.map(byte_at).eq(bytes.iter().copied()));
        self.received += bytes.len();
    }

    /// Returns whether all bytes have arrived.
    fn is_complete(&self) -> bool {
        self.received == self.sent
    }
}

/// Returns the byte at a position of a flow.
fn byte_at(position: usize) -> u8 {
    u8::try_from(position % 251).unwrap()
}

/// A client and the VM's end of its connection.
pub(super) struct Connection {
    /// The TLS state of the client.
    tls: ClientConnection,
    /// The socket of the client, unless the client has closed it.
    pub(super) client: Option<TcpStream>,
    /// The socket of the VM, once the gateway has connected to it.
    pub(super) vm: Option<UnixStream>,
    /// Whether the gateway may connect the client to the VM.
    pub(super) is_permitted: bool,
    /// Whether both sides have followed the protocol and can still communicate.
    pub(super) is_intact: bool,
    /// The encrypted bytes that the client has not transmitted yet.
    pub(super) encrypted: Vec<u8>,
    /// The data for the VM.
    pub(super) to_vm: Flow,
    /// The data for the client.
    pub(super) to_client: Flow,
    /// Whether the client has ended its data, and whether the VM knows.
    client_end: End,
    /// Whether the VM has ended its data, and whether the client knows.
    vm_end: End,
}

/// The state of the end of a flow.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct End {
    /// Whether the sender has ended the flow.
    is_sent: bool,
    /// Whether the receiver has read the end.
    is_received: bool,
}

impl Connection {
    /// Connects a client to a gateway.
    pub(super) fn new(gateway: &Gateway, certificate: Certificate) -> Self {
        let identities = identities();
        let identity = match certificate {
            Certificate::Valid => Some(&identities.valid),
            Certificate::Missing => None,
            Certificate::Foreign => Some(&identities.foreign),
        };
        let address = gateway.address().unwrap();
        let stream = identities.authority.connect(address, identity);
        let (tls, client) = (stream.conn, stream.sock);
        client.set_nonblocking(true).unwrap();
        // Otherwise, many runs would use up the ports of the host.
        set_socket_linger(&client, Some(Duration::ZERO)).unwrap();
        // The gateway is then soon unable to send more.
        set_socket_recv_buffer_size(&client, PIECE_SIZE).unwrap();
        let mut connection = Self {
            tls,
            client: Some(client),
            vm: None,
            is_permitted: certificate == Certificate::Valid,
            is_intact: certificate == Certificate::Valid,
            encrypted: Vec::new(),
            to_vm: Flow::default(),
            to_client: Flow::default(),
            client_end: End::default(),
            vm_end: End::default(),
        };
        connection.collect_encrypted();
        connection
    }

    /// Moves the output of the TLS state to the encrypted bytes.
    fn collect_encrypted(&mut self) {
        while self.tls.wants_write() {
            self.tls.write_tls(&mut self.encrypted).unwrap();
        }
    }

    /// Encrypts the next bytes for the VM.
    pub(super) fn encrypt(&mut self, count: usize) {
        if self.client_end.is_sent || self.client.is_none() {
            return;
        }
        let content = self.to_vm.next(count);
        // The TLS state limits the data before the end of the handshake.
        self.to_vm.sent += self.tls.writer().write(&content).unwrap();
        self.collect_encrypted();
    }

    /// Transmits up to this number of encrypted bytes.
    pub(super) fn transmit(&mut self, count: usize) {
        let Some(client) = &mut self.client else {
            return;
        };
        let count = count.min(self.encrypted.len());
        match client.write(&self.encrypted[..count]) {
            Ok(count) => drop(self.encrypted.drain(..count)),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => assert!(self.may_end(), "{error}"),
        }
    }

    /// Receives up to this number of encrypted bytes.
    pub(super) fn receive_from_vm(&mut self, count: usize) {
        let Some(client) = &mut self.client else {
            return;
        };
        let mut bytes = vec![0; count];
        let count = match client.read(&mut bytes) {
            Ok(count) => count,
            Err(error) if error.kind() == ErrorKind::WouldBlock => return,
            Err(error) => return assert!(self.may_end(), "{error}"),
        };
        let mut received = &bytes[..count];
        while !received.is_empty() {
            self.tls.read_tls(&mut received).unwrap();
            if let Err(error) = self.tls.process_new_packets() {
                assert!(!self.is_intact, "{error}");
                self.client = None;
                return;
            }
            self.read_decrypted();
        }
        self.collect_encrypted();
    }

    /// Checks the decrypted bytes.
    fn read_decrypted(&mut self) {
        let mut bytes = vec![0; PIECE_SIZE];
        loop {
            match self.tls.reader().read(&mut bytes) {
                Ok(0) => {
                    assert!(self.vm_end.is_sent || !self.is_intact);
                    self.vm_end.is_received = true;
                    return;
                }
                Ok(count) => self.to_client.receive(&bytes[..count]),
                Err(error) => {
                    // There is no more data yet, or the gateway has closed the connection without
                    // an announcement.
                    let is_expected = error.kind() == ErrorKind::WouldBlock || !self.is_intact;
                    return assert!(is_expected, "{error}");
                }
            }
        }
    }

    /// Sends bytes from the VM.
    pub(super) fn send_to_client(&mut self, count: usize) {
        let content = self.to_client.next(count);
        let Some(vm) = self.vm.as_mut().filter(|_| !self.vm_end.is_sent) else {
            return;
        };
        match vm.write(&content) {
            Ok(count) => self.to_client.sent += count,
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => assert!(!self.is_intact, "{error}"),
        }
    }

    /// Receives up to this number of bytes in the VM.
    pub(super) fn receive_from_client(&mut self, count: usize) {
        let Some(vm) = &mut self.vm else {
            return;
        };
        let mut bytes = vec![0; count];
        match vm.read(&mut bytes) {
            Ok(0) if count > 0 => {
                assert!(self.client_end.is_sent || self.may_end());
                self.client_end.is_received = true;
            }
            Ok(count) => self.to_vm.receive(&bytes[..count]),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => assert!(!self.is_intact, "{error}"),
        }
    }

    /// Returns whether the gateway may have closed the connection to one of the sides.
    fn may_end(&self) -> bool {
        !self.is_intact || self.vm_end.is_sent
    }

    /// Performs an action that is independent of the gateway.
    pub(super) fn perform(&mut self, step: &Step<'_>) {
        match *step {
            Step::FillVm | Step::FillClient => {}
            Step::Encrypt(count) => self.encrypt(count.number()),
            Step::Transmit(count) => self.transmit(count.number()),
            Step::TransmitAll => self.transmit(usize::MAX),
            Step::ReceiveFromVm(count) => self.receive_from_vm(count.number()),
            Step::SendToClient(count) => self.send_to_client(count.number()),
            Step::ReceiveFromClient(count) => self.receive_from_client(count.number()),
            Step::EndClient => {
                // The protocol has no such announcement before the end of the handshake.
                self.is_intact &= !self.tls.is_handshaking();
                self.tls.send_close_notify();
                self.collect_encrypted();
                self.client_end.is_sent = true;
            }
            Step::EndVm => {
                if let Some(vm) = &self.vm {
                    // macOS reports an error if the gateway has closed the connection.
                    let _ = vm.shutdown(Shutdown::Write);
                    self.vm_end.is_sent = true;
                }
            }
            Step::CloseVm => {
                if self.vm.take().is_some() {
                    self.is_intact = false;
                }
            }
            Step::Corrupt(position, mask) => {
                if let Some(byte) = self.encrypted.get_mut(usize::from(position)) {
                    *byte ^= mask;
                    self.is_intact &= mask == 0;
                }
            }
            Step::Insert(bytes) => {
                self.encrypted.splice(..0, bytes.iter().copied());
                self.is_intact &= bytes.is_empty();
            }
            Step::ShutDownClient => {
                if let Some(client) = &self.client {
                    let _ = client.shutdown(Shutdown::Write);
                    self.is_intact = false;
                }
            }
            Step::CloseClient => {
                self.client = None;
                self.is_intact = false;
            }
        }
    }

    /// Returns whether each side has everything that the other one has sent. The gateway discards
    /// data for a VM that has ended the connection.
    pub(super) fn is_settled(&self) -> bool {
        let is_known = |end: End| end.is_received || !end.is_sent;
        let has_vm_data = self.to_vm.is_complete() && is_known(self.client_end);
        self.vm.is_some()
            && self.to_client.is_complete()
            && is_known(self.vm_end)
            && (has_vm_data || self.vm_end.is_sent)
    }
}
