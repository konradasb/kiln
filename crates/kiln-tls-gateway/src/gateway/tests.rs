//! Tests of the gateway with real sockets and certificates.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown};
use std::os::unix::net::UnixListener;
use std::thread::{self, JoinHandle};

use kiln_test_files::TestDirectory;
use kiln_tls::{TestAuthority, TestIdentity};
use rustix::event::{Timespec, poll};
use rustls::{ClientConnection, StreamOwned};

use super::*;

/// How long anything may take.
const PATIENCE: Duration = Duration::from_secs(20);

/// How long a gateway may have nothing to do. A test whose data have got stuck fails with what the
/// gateway waits for, before anyone else loses patience.
const GATEWAY_PATIENCE: Duration = Duration::from_secs(10);

/// A client that speaks TLS.
type Client = StreamOwned<ClientConnection, TcpStream>;

/// A gateway on a thread, and the socket that stands for its VM.
struct Fixture {
    authority: TestAuthority,
    address: SocketAddr,
    vm: UnixListener,
    /// The connection that tells the gateway whether the VM is there.
    watch: UnixStream,
    thread: JoinHandle<()>,
    _directory: TestDirectory,
}

impl Fixture {
    fn new() -> Self {
        Self::with(|_| {})
    }

    /// Returns one whose gateway was changed before it serves.
    fn with(change: impl FnOnce(&mut Gateway)) -> Self {
        let directory = TestDirectory::new("gateway");
        let authority = TestAuthority::default();
        let credentials = authority.write_host_credentials(&directory);
        let socket = directory.join("api");
        let vm = UnixListener::bind(&socket).unwrap();
        let anywhere = (Ipv4Addr::LOCALHOST, 0).into();
        let mut gateway = Gateway::open(anywhere, &credentials, &socket).unwrap();
        change(&mut gateway);
        let (watch, _) = vm.accept().unwrap();
        Self {
            authority,
            address: gateway.address().unwrap(),
            vm,
            watch,
            thread: thread::spawn(move || serve_until_vm_is_gone(&mut gateway)),
            _directory: directory,
        }
    }

    /// Returns a client that may come in.
    fn client(&self) -> Client {
        self.client_with(Some(&self.authority.sign()))
    }

    fn client_with(&self, identity: Option<&TestIdentity>) -> Client {
        let client = self.authority.connect(self.address, identity);
        client.sock.set_read_timeout(Some(PATIENCE)).unwrap();
        client
    }

    /// Returns the next connection that the VM gets.
    fn accept(&self) -> UnixStream {
        let mut files = [PollFd::new(&self.vm, PollFlags::IN)];
        let patience = Timespec::try_from(PATIENCE).unwrap();
        let ready = poll(&mut files, Some(&patience)).unwrap();
        assert_eq!(ready, 1, "the gateway has not connected to the VM");
        let (stream, _) = self.vm.accept().unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        stream
    }

    /// Stops the VM, and with it the gateway. Fails if there is an unaccepted connection.
    fn finish(self) {
        self.vm.set_nonblocking(true).unwrap();
        let unexpected = self.vm.accept().map(drop).unwrap_err();
        assert_eq!(unexpected.kind(), ErrorKind::WouldBlock);
        drop((self.vm, self.watch));
        self.thread.join().unwrap();
    }
}

fn serve_until_vm_is_gone(gateway: &mut Gateway) {
    while gateway.serve() == VmPresence::Present {
        let timeout = gateway.timeout();
        let patience = Timespec::try_from(timeout.unwrap_or(GATEWAY_PATIENCE)).unwrap();
        let mut files: Vec<_> = gateway.files().collect();
        let ready = poll(&mut files, Some(&patience)).unwrap();
        assert!(ready > 0 || timeout.is_some(), "stuck with {files:?}");
    }
}

fn read_exactly(stream: &mut impl Read, count: usize) -> Vec<u8> {
    let mut bytes = vec![0; count];
    stream.read_exact(&mut bytes).unwrap();
    bytes
}

/// Returns all that comes until the other side has no more to say. macOS does not always wake a
/// thread that waits for that on a Unix socket, about once in 5000 times, so this asks again.
fn read_until_the_end(stream: &mut UnixStream) -> Vec<u8> {
    let started = Instant::now();
    let pause = Duration::from_millis(100);
    stream.set_read_timeout(Some(pause)).unwrap();
    let mut received = Vec::new();
    while let Err(error) = stream.read_to_end(&mut received) {
        let is_patient = error.kind() == ErrorKind::WouldBlock && started.elapsed() < PATIENCE;
        assert!(is_patient, "{error} after {} bytes", received.len());
    }
    received
}

#[test]
fn a_known_client_speaks_to_the_vm() {
    let fixture = Fixture::new();
    let mut client = fixture.client();
    client.write_all(b"request").unwrap();
    let mut vm = fixture.accept();
    assert_eq!(read_exactly(&mut vm, 7), b"request");
    vm.write_all(b"answer").unwrap();
    assert_eq!(read_exactly(&mut client, 6), b"answer");

    // Each side can end its half of it.
    client.conn.send_close_notify();
    client.flush().unwrap();
    assert_eq!(vm.read(&mut [0]).unwrap(), 0);
    vm.write_all(b"the rest").unwrap();
    drop(vm);
    let mut rest = Vec::new();
    client.read_to_end(&mut rest).unwrap();
    assert_eq!(rest, b"the rest");
    fixture.finish();
}

#[test]
fn a_client_without_the_right_certificate_never_reaches_the_vm() {
    let fixture = Fixture::new();
    let of_another = TestAuthority::default().sign();
    for identity in [None, Some(&of_another)] {
        let mut client = fixture.client_with(identity);
        // It learns this only when it reads, as it need not wait to write.
        let _ = client.write_all(b"request");
        let refusal = client.read(&mut [0]).unwrap_err();
        assert_ne!(refusal.kind(), ErrorKind::WouldBlock, "{refusal}");
    }
    let mut stranger = TcpStream::connect(fixture.address).unwrap();
    stranger.set_read_timeout(Some(PATIENCE)).unwrap();
    stranger.write_all(b"GET /v1/vms HTTP/1.1\r\n\r\n").unwrap();
    let mut answer = Vec::new();
    let _ = stranger.read_to_end(&mut answer);
    assert!(!answer.starts_with(b"HTTP"), "{answer:?}");
    fixture.finish();
}

#[test]
fn much_data_arrives_as_it_was_sent() {
    let fixture = Fixture::new();
    let mut client = fixture.client();
    let sent: Vec<u8> = (0..3_000_000_u32)
        .map(|index| index.wrapping_mul(7).to_le_bytes()[1])
        .collect();
    client.write_all(&sent[..1]).unwrap();
    let mut vm = fixture.accept();
    let echo = thread::spawn(move || {
        let received = read_until_the_end(&mut vm);
        // Only now, so that the other side has to wait for a client that does not read.
        vm.write_all(&received).unwrap();
    });
    client.write_all(&sent[1..]).unwrap();
    client.conn.send_close_notify();
    client.flush().unwrap();
    thread::sleep(Duration::from_millis(50));
    let mut received = Vec::new();
    client.read_to_end(&mut received).unwrap();
    assert!(received == sent, "{} bytes came back", received.len());
    echo.join().unwrap();
    fixture.finish();
}

#[test]
fn a_client_that_does_not_say_who_it_is_has_to_leave() {
    let fixture = Fixture::with(|gateway| gateway.handshake_timeout = Duration::from_millis(50));
    let mut silent = TcpStream::connect(fixture.address).unwrap();
    silent.set_read_timeout(Some(PATIENCE)).unwrap();
    assert_eq!(silent.read(&mut [0]).unwrap(), 0);
    fixture.finish();
}

#[test]
fn idle_clients_do_not_block_others() {
    let fixture = Fixture::new();
    let connect = |_| TcpStream::connect(fixture.address).unwrap();
    let _silent: Vec<_> = (0..MAX_CONNECTIONS * 2).map(connect).collect();
    let mut client = fixture.client();
    client.write_all(b"request").unwrap();
    assert_eq!(read_exactly(&mut fixture.accept(), 7), b"request");
    fixture.finish();
}

#[test]
fn known_clients_keep_their_places() {
    let fixture = Fixture::new();
    let connect = |_| {
        let mut client = fixture.client();
        client.write_all(b"1").unwrap();
        (client, fixture.accept())
    };
    let mut pairs: Vec<_> = (0..MAX_CONNECTIONS).map(connect).collect();
    let mut next = fixture.client();
    // The gateway does not answer it. An accepted client gets the answer much sooner.
    let pause = Duration::from_millis(200);
    next.sock.set_read_timeout(Some(pause)).unwrap();
    let refusal = next.write_all(b"2").unwrap_err();
    assert_eq!(refusal.kind(), ErrorKind::WouldBlock);
    for (client, vm) in &mut pairs {
        vm.write_all(b"3").unwrap();
        assert_eq!(read_exactly(client, 1), b"3");
    }
    // A client that has all data of the VM can be replaced, although it is still connected.
    let (_ended, vm) = pairs.pop().unwrap();
    drop(vm);
    next.sock.set_read_timeout(Some(PATIENCE)).unwrap();
    next.write_all(b"2").unwrap();
    assert_eq!(read_exactly(&mut fixture.accept(), 1), b"2");
    // No connection outlives the process that has it.
    drop(pairs);
    fixture.finish();
}

#[test]
fn a_client_that_reads_nothing_can_be_replaced() {
    let stall_timeout = Duration::from_millis(300);
    let fixture = Fixture::with(|gateway| gateway.stall_timeout = stall_timeout);
    let connect = |_| {
        let mut client = fixture.client();
        client.write_all(b"1").unwrap();
        (client, fixture.accept())
    };
    let mut pairs: Vec<_> = (0..MAX_CONNECTIONS).map(connect).collect();
    let (_, stalled) = &mut pairs[1];
    say_all_that_fits(stalled);
    let mut next = fixture.client();
    next.write_all(b"2").unwrap();
    assert_eq!(read_exactly(&mut fixture.accept(), 1), b"2");
    // The other clients are still connected.
    pairs.remove(1);
    for (client, vm) in &mut pairs {
        vm.write_all(b"3").unwrap();
        assert_eq!(read_exactly(client, 1), b"3");
    }
    drop(pairs);
    fixture.finish();
}

#[test]
fn an_unreachable_client_is_detected() {
    let fixture = Fixture::with(|gateway| {
        // The connections inherit the option.
        assert!(rustix::net::sockopt::socket_keepalive(&gateway.listener).unwrap());
    });
    fixture.finish();
}

#[test]
fn a_client_that_vanishes_leaves_the_vm_too() {
    let fixture = Fixture::new();
    let mut client = fixture.client();
    client.write_all(b"1").unwrap();
    let mut vm = fixture.accept();
    client.sock.shutdown(Shutdown::Both).unwrap();
    assert_eq!(read_exactly(&mut vm, 1), b"1");
    assert_eq!(vm.read(&mut [0]).unwrap(), 0);
    fixture.finish();
}

/// macOS does not report a reset to `poll` without any requested events.
#[test]
#[cfg(target_os = "linux")]
fn a_client_that_resets_its_connection_leaves_a_vm_that_reads_nothing() {
    let fixture = Fixture::new();
    let mut client = fixture.client();
    client.write_all(b"1").unwrap();
    let vm = fixture.accept();
    client.sock.set_nonblocking(true).unwrap();
    let mut last = Instant::now();
    while last.elapsed() < Duration::from_millis(100) {
        match client.write(&[1; 4096]) {
            Ok(count) => {
                assert!(count > 0);
                last = Instant::now();
            }
            Err(error) => assert_eq!(error.kind(), ErrorKind::WouldBlock),
        }
    }
    // The kernel then resets the connection instead of sending the remaining data.
    rustix::net::sockopt::set_socket_linger(&client.sock, Some(Duration::ZERO)).unwrap();
    drop(client);
    let mut files = [PollFd::new(&vm, PollFlags::empty())];
    let patience = Timespec::try_from(PATIENCE).unwrap();
    assert_eq!(poll(&mut files, Some(&patience)).unwrap(), 1);
    assert!(files[0].revents().contains(PollFlags::HUP));
    fixture.finish();
}

/// Has the VM say so much to a client that some of it is still on the way, and returns how
/// much that was.
fn say_all_that_fits(vm: &mut UnixStream) -> usize {
    vm.set_nonblocking(true).unwrap();
    let (mut count, mut last) = (0, Instant::now());
    while last.elapsed() < Duration::from_millis(100) {
        match vm.write(&[7; 4096]) {
            Ok(more) => (count, last) = (count + more, Instant::now()),
            Err(error) => assert_eq!(error.kind(), ErrorKind::WouldBlock),
        }
    }
    count
}

#[test]
fn a_client_gets_all_that_the_vm_said_before_its_end() {
    let fixture = Fixture::new();
    let mut client = fixture.client();
    client.write_all(b"1").unwrap();
    let mut vm = fixture.accept();
    assert_eq!(read_exactly(&mut vm, 1), b"1");
    let count = say_all_that_fits(&mut vm);
    drop((vm, fixture.vm, fixture.watch));
    // The gateway detects the exit of the VM during this time.
    thread::sleep(Duration::from_millis(50));
    let mut said = Vec::new();
    client.read_to_end(&mut said).unwrap();
    assert_eq!(said.len(), count);
    fixture.thread.join().unwrap();
}

#[test]
fn a_client_that_ends_its_input_late_gets_the_last_data() {
    let fixture = Fixture::new();
    let mut client = fixture.client();
    client.write_all(b"1").unwrap();
    let mut vm = fixture.accept();
    assert_eq!(read_exactly(&mut vm, 1), b"1");
    let count = say_all_that_fits(&mut vm);
    drop(vm);
    client.conn.send_close_notify();
    client.flush().unwrap();
    // The gateway receives the end of the input during this time.
    thread::sleep(Duration::from_millis(50));
    let mut said = Vec::new();
    client.read_to_end(&mut said).unwrap();
    assert_eq!(said.len(), count);
    fixture.finish();
}

#[test]
fn a_client_gets_the_answer_of_a_vm_that_does_not_read_everything() {
    let fixture = Fixture::new();
    let mut client = fixture.client();
    // More than the socket of the VM holds, but less than all sockets on the way.
    client.write_all(&vec![1; 250_000]).unwrap();
    client.flush().unwrap();
    let mut vm = fixture.accept();
    assert_eq!(read_exactly(&mut vm, 1), [1]);
    // The gateway fills the socket of the VM during this time.
    thread::sleep(Duration::from_millis(50));
    vm.write_all(b"answer").unwrap();
    drop(vm);
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).unwrap();
    assert_eq!(answer, b"answer");
    fixture.finish();
}

#[test]
fn a_client_that_still_sends_gets_the_last_response() {
    let fixture = Fixture::new();
    let mut client = fixture.client();
    client.write_all(b"1").unwrap();
    let mut vm = fixture.accept();
    assert_eq!(read_exactly(&mut vm, 1), b"1");
    vm.write_all(b"answer").unwrap();
    drop(vm);
    // The gateway has closed its stream as soon as the client sees the end.
    let mut answer = Vec::new();
    client.read_to_end(&mut answer).unwrap();
    assert_eq!(answer, b"answer");
    // A reset by the kernel would fail one of these writes.
    for _ in 0..10 {
        client.sock.write_all(&[1; 1000]).unwrap();
        thread::sleep(Duration::from_millis(5));
    }
    let begin = Instant::now();
    fixture.finish();
    // The client has not closed the connection.
    assert!(begin.elapsed() < Duration::from_secs(5));
    drop(client);
}

#[test]
fn a_client_that_takes_nothing_does_not_keep_the_gateway() {
    let fixture = Fixture::with(|gateway| gateway.farewell_timeout = Duration::from_millis(100));
    // One of them is not even in.
    let _stranger = TcpStream::connect(fixture.address).unwrap();
    let mut client = fixture.client();
    client.write_all(b"1").unwrap();
    let mut vm = fixture.accept();
    assert_eq!(read_exactly(&mut vm, 1), b"1");
    say_all_that_fits(&mut vm);
    drop((vm, fixture.vm, fixture.watch));
    fixture.thread.join().unwrap();
}

#[test]
fn a_vm_that_only_closes_a_connection_is_still_there() {
    let mut fixture = Fixture::new();
    // As the API does if its process has too many files.
    fixture.watch.shutdown(Shutdown::Both).unwrap();
    fixture.watch = fixture.accept();
    let mut client = fixture.client();
    client.write_all(b"1").unwrap();
    assert_eq!(read_exactly(&mut fixture.accept(), 1), b"1");
    fixture.finish();
}

#[test]
fn a_shortage_of_the_host_is_not_the_end_of_the_vm() {
    let mut fixture = Fixture::with(|gateway| {
        let VmProcess::Present(watch) = &gateway.vm else {
            unreachable!("the gateway has just connected");
        };
        watch.shutdown(Shutdown::Both).unwrap();
        gateway.look_for_vm(|_| Err(Errno::NFILE.into()));
        assert_eq!(gateway.serve(), VmPresence::Present);
        assert!(gateway.timeout().unwrap() <= RETRY_PAUSE);
    });
    fixture.watch = fixture.accept();
    let mut client = fixture.client();
    client.write_all(b"1").unwrap();
    assert_eq!(read_exactly(&mut fixture.accept(), 1), b"1");
    fixture.finish();
}

#[test]
fn what_is_wrong_is_said() {
    let directory = TestDirectory::new("gateway");
    let authority = TestAuthority::default();
    let good = authority.write_host_credentials(&directory);
    let socket = directory.join("api");
    let anywhere = (Ipv4Addr::LOCALHOST, 0).into();
    let error = |credentials: &HostCredentials| {
        let gateway = Gateway::open(anywhere, credentials, &socket);
        gateway.unwrap_err().to_string()
    };
    assert!(error(&good).starts_with("cannot connect to "));

    let mut credentials = good.clone();
    credentials.key = directory.join("nothing");
    assert!(error(&credentials).starts_with("cannot read a private key from "));

    let _vm = UnixListener::bind(&socket).unwrap();
    let taken = TcpListener::bind(anywhere).unwrap();
    let address = taken.local_addr().unwrap();
    let error = Gateway::open(address, &good, &socket).unwrap_err();
    assert!(error.to_string().starts_with("cannot listen at 127.0.0.1:"));
}
