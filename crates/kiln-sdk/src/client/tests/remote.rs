//! Tests of a client on another host, with Kiln's own server behind a real gateway.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, TcpListener};

use kiln_test_files::TestDirectory;
use kiln_tls::TestAuthority;
use kiln_tls_gateway::{Gateway, VmPresence};
use rustix::event::{Timespec, poll};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

use super::*;
use crate::client::output_stream::tests::with_stalled_reader;
use crate::{Child, ForkOptions, MigrationOptions, RemoteError};

/// The time limit for everything in a test.
pub(super) const PATIENCE: Duration = Duration::from_secs(10);

/// A gateway on a thread, a served VM behind it, and a remote client.
struct Exposed {
    client: Client,
    authority: TestAuthority,
    credentials: ClientCredentials,
    address: String,
    directory: TestDirectory,
    served: Option<Served>,
    gateway: Option<JoinHandle<()>>,
}

impl Exposed {
    fn start() -> Self {
        Self::expose(Served::start())
    }

    fn expose(served: Served) -> Self {
        let directory = TestDirectory::new("sdk");
        let authority = TestAuthority::default();
        let host = authority.write_host_credentials(&directory);
        let credentials = authority.write_client_credentials(&directory);
        let anywhere = (Ipv4Addr::LOCALHOST, 0).into();
        let api = served.client.socket().unwrap();
        let mut gateway = Gateway::open(anywhere, &host, api).unwrap();
        let address = gateway.address().unwrap().to_string();
        let gateway = thread::spawn(move || {
            while gateway.serve() == VmPresence::Present {
                let timeout = gateway.timeout().unwrap_or(PATIENCE);
                let timeout = Timespec::try_from(timeout).unwrap();
                let mut files: Vec<_> = gateway.files().collect();
                poll(&mut files, Some(&timeout)).unwrap();
            }
        });
        let client = Client::remote(&address, &credentials).unwrap();
        Self {
            client: client.with_timeout(PATIENCE),
            authority,
            credentials,
            address,
            directory,
            served: Some(served),
            gateway: Some(gateway),
        }
    }
}

impl Drop for Exposed {
    fn drop(&mut self) {
        // The gateway ends with the VM.
        self.served.take();
        self.gateway.take().unwrap().join().unwrap();
    }
}

#[test]
fn requests_change_the_state_of_a_remote_vm() {
    let exposed = Exposed::start();
    let client = &exposed.client;
    assert_eq!(client.socket(), None);
    assert_eq!(client.version().unwrap(), version());
    let vm = client.create(&request("/vmlinux").started()).unwrap();
    assert_eq!(vm.state, VmState::Running);
    let missing = client.vm("other").unwrap_err();
    assert_eq!(missing.code(), Some(ErrorCode::VmNotFound));

    let mut events = client.events("web", None).unwrap();
    assert_eq!(events.next().unwrap().unwrap().change, Change::Created);
    client.delete("web").unwrap();
    assert!(events.all(|event| event.is_ok()));
}

#[test]
fn a_remote_console_ends_with_the_guest() {
    let exposed = Exposed::start();
    let client = &exposed.client;
    client.create(&request("/vmlinux").started()).unwrap();
    let mut output = String::new();
    let mut console = client.console("web").unwrap();
    console.read_to_string(&mut output).unwrap();
    assert!(output.ends_with("hello "), "{output}");
}

#[test]
fn programs_in_a_remote_guest_are_reachable() {
    let exposed = Exposed::start();
    exposed.client.create(&request_with_vsock()).unwrap();
    connect_to_ports(&exposed.client);
}

/// Accepts consoles, returns all input to the sender once it is complete, and returns it here too.
fn serve_echo(listener: &TcpListener, config: &Arc<ServerConfig>, count: usize) -> Vec<Vec<u8>> {
    let serve_one = |_| {
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        let tls = ServerConnection::new(Arc::clone(config)).unwrap();
        let mut stream = StreamOwned::new(tls, stream);
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        // The first output is in the same TLS record as the headers.
        let response = b"HTTP/1.1 101 Switching Protocols\r\n\r\nhello";
        stream.write_all(response).unwrap();
        let mut input = Vec::new();
        // Both fail if the client has closed the console, and not only its input.
        let _ = stream.read_to_end(&mut input);
        let _ = stream.write_all(&input).and_then(|()| stream.flush());
        stream.conn.send_close_notify();
        let _ = stream.flush();
        input
    };
    (0..count).map(serve_one).collect()
}

#[test]
fn a_remote_console_carries_both_directions() {
    let authority = TestAuthority::default();
    let directory = TestDirectory::new("sdk");
    let credentials = authority.write_client_credentials(&directory);
    let config = authority.write_host_credentials(&directory).server_config();
    let config = Arc::new(config.unwrap());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let server = thread::spawn(move || serve_echo(&listener, &config, 2));
    let client = Client::remote(address, &credentials).unwrap();

    let mut console = client.console("web").unwrap();
    console.set_read_timeout(Some(PATIENCE)).unwrap();
    let mut hello = [0; 5];
    console.read_exact(&mut hello).unwrap();
    assert_eq!(&hello, b"hello");
    // More than the buffers of all sockets hold.
    let input: Vec<u8> = (0..=250).cycle().take(4 << 20).collect();
    console.write_all(&input).unwrap();
    console.shutdown(Shutdown::Write).unwrap();
    let mut output = Vec::new();
    console.read_to_end(&mut output).unwrap();
    assert!(output == input, "{} bytes", output.len());

    // A closed console ends its relay, and thereby the connection.
    drop(client.console("web").unwrap());
    let received = server.join().unwrap();
    let lengths: Vec<_> = received.iter().map(Vec::len).collect();
    assert_eq!(lengths, [input.len(), 0]);
}

#[test]
fn requests_with_open_files_are_refused() {
    let exposed = Exposed::start();
    let client = &exposed.client;
    client.create(&request("/vmlinux").started()).unwrap();
    let child = Child::new("web-1", exposed.directory.join("child"));
    let forked = client.fork("web", vec![child], &ForkOptions::default());
    assert!(matches!(forked, Err(Error::FilesNotSent)));
    let created = client.create(&request("/dev/fd/0")).unwrap_err();
    assert!(matches!(created, Error::FilesNotSent), "{created}");
    // The destination receives no request.
    let destination = Served::start();
    let migrated = client.migrate("web", &destination.client, &MigrationOptions::default());
    assert!(matches!(migrated, Err(Error::FilesNotSent)));
    assert_eq!(destination.client.vms().unwrap(), []);
}

#[test]
fn a_vm_moves_to_a_remote_host() {
    let exposed = Exposed::start();
    let source = Served::start();
    source
        .client
        .create(&request("/vmlinux").started())
        .unwrap();
    let options = MigrationOptions::default();
    let vm = source.client.migrate("web", &exposed.client, &options);
    assert_eq!(vm.unwrap().state, VmState::Stopped);
    assert_eq!(exposed.client.vms().unwrap().len(), 1);
}

#[test]
fn an_incomplete_snapshot_stream_is_an_error() {
    let exposed = Exposed::start();
    let client = &exposed.client;
    client.create(&request("/vmlinux").started()).unwrap();
    let options = SnapshotOptions::default();

    // This server sends a text in place of a snapshot.
    let directory = exposed.directory.join("snapshot");
    let error = client.create_snapshot("web", &directory, &options);
    assert!(matches!(error, Err(Error::SnapshotStream(_))), "{error:?}");
    assert!(!directory.exists());
    let copy = exposed.directory.join("stream");
    let output = fs::File::create(&copy).unwrap();
    let error = client.stream_snapshot("web", &output, &options);
    assert!(matches!(error, Err(Error::SnapshotStream(_))), "{error:?}");
    assert!(fs::read_to_string(&copy).unwrap().starts_with("stream of "));

    let full = fs::File::open(&copy).unwrap();
    let error = client.stream_snapshot("web", &full, &options);
    assert!(matches!(error, Err(Error::SnapshotOutput(_))), "{error:?}");
}

#[test]
fn an_incomplete_dump_is_an_error() {
    let exposed = Exposed::start();
    let client = &exposed.client;
    client.create(&request("/vmlinux").started()).unwrap();

    // This server sends a text in place of a dump.
    let path = exposed.directory.join("dump");
    let error = client.create_dump("web", &path);
    assert!(matches!(error, Err(Error::IncompleteDump)), "{error:?}");
    assert!(!path.exists());
    let output = fs::File::create(&path).unwrap();
    let error = client.stream_dump("web", &output);
    assert!(matches!(error, Err(Error::IncompleteDump)), "{error:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), "dump");
}

#[test]
fn a_stalled_output_does_not_extend_the_time_limit() {
    let exposed = Exposed::start();
    let client = &exposed.client;
    client.create(&request("/vmlinux").started()).unwrap();
    let hurried = client.clone().with_timeout(Duration::from_millis(500));
    let options = SnapshotOptions::default();
    let error = with_stalled_reader(|output| hurried.stream_snapshot("web", output, &options));
    assert!(matches!(error, Err(Error::TimedOut)), "{error:?}");
}

#[test]
fn a_cancelled_remote_snapshot_leaves_no_files() {
    let exposed = Exposed::expose(Served::with_snapshots(SavingState::Writing));
    let client = &exposed.client;
    client.create(&request("/vmlinux").started()).unwrap();
    exposed.served.as_ref().unwrap().cancel_snapshot(client);
}

#[test]
fn both_sides_verify_the_certificate_authority() {
    let exposed = Exposed::start();
    let other_directory = exposed.directory.join("other");
    fs::create_dir(&other_directory).unwrap();
    let other = TestAuthority::default().write_client_credentials(&other_directory);
    let remote = |credentials: &ClientCredentials| {
        let client = Client::remote(&exposed.address, credentials).unwrap();
        client.with_timeout(PATIENCE)
    };

    let error = remote(&other).version().unwrap_err();
    assert!(matches!(error, Error::HostNotReached { .. }), "{error}");
    assert!(error.to_string().contains("certificate"), "{error}");
    let stranger = ClientCredentials {
        host_authority: exposed.credentials.host_authority.clone(),
        ..other
    };
    // The host refuses this client after the handshake, so the request may have been sent.
    let error = remote(&stranger).version().unwrap_err();
    assert!(matches!(error, Error::Interrupted(_)), "{error}");

    let second = exposed.authority.write_client_credentials(&other_directory);
    assert_eq!(remote(&second).version().unwrap(), version());
    let error = Client::remote("localhost", &second).unwrap_err();
    assert!(matches!(error, RemoteError::InvalidAddress(_)), "{error}");
}

#[test]
fn a_silent_host_does_not_block_a_client() {
    let directory = TestDirectory::new("sdk");
    let credentials = TestAuthority::default().write_client_credentials(&directory);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let client = Client::remote(address, &credentials).unwrap();
    let started = Instant::now();
    let hurried = client.clone().with_timeout(Duration::from_millis(50));
    let error = hurried.version();
    let Err(Error::HostNotReached { source, .. }) = error else {
        unreachable!("{error:?}");
    };
    assert_eq!(source.kind(), ErrorKind::TimedOut);

    let (cancellation, trigger) = io::pipe().unwrap();
    let client = client.with_cancellation(cancellation);
    thread::scope(|scope| {
        let request = scope.spawn(|| client.version());
        // The first connection is that of the client with a time limit.
        drop(listener.accept().unwrap());
        let (connection, _) = listener.accept().unwrap();
        // The client has sent its part of the handshake, and waits for the answer.
        assert_eq!(connection.peek(&mut [0]).unwrap(), 1);
        drop(trigger);
        let error = request.join().unwrap();
        assert!(matches!(error, Err(Error::Cancelled)), "{error:?}");
    });
    assert!(started.elapsed() < PATIENCE);
}
