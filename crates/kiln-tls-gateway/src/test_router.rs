//! A gateway to several VMs for tests of the clients.
//!
//! Kiln has no such gateway of its own. This one does what the clients expect of any: it checks an
//! access token, finds the VM by the start of the path, and forwards the rest of the connection.
#![expect(
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use kiln_tls::TestAuthority;
use rustls::{ServerConfig, ServerConnection, StreamOwned};

/// The delay after which a connection without data is looked at again.
const INTERVAL: Duration = Duration::from_micros(100);

/// A TLS connection of a client.
type Client = StreamOwned<ServerConnection, TcpStream>;

/// A gateway on a thread, which ends when this is dropped.
#[derive(Debug)]
pub struct TestRouter {
    /// Its address.
    address: SocketAddr,
    /// What its threads share.
    shared: Arc<Shared>,
    /// The thread that accepts connections.
    thread: Option<JoinHandle<()>>,
}

/// What the threads of a gateway share.
#[derive(Debug)]
struct Shared {
    /// The only valid token.
    token: String,
    /// The start of the path and the API socket of each VM.
    vms: Vec<(String, PathBuf)>,
    /// The heads of all requests so far.
    requests: Mutex<Vec<String>>,
    /// Whether the test is over.
    is_over: AtomicBool,
}

impl TestRouter {
    /// Starts a gateway on the loopback address, with a certificate of `authority`. `vms` contains the
    /// start of the path, such as `/team`, and the API socket of each VM.
    #[must_use]
    pub fn start(authority: &TestAuthority, token: &str, vms: Vec<(String, PathBuf)>) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let config = Arc::new(authority.public_server_config());
        let shared = Arc::new(Shared {
            token: token.to_owned(),
            vms,
            requests: Mutex::default(),
            is_over: AtomicBool::new(false),
        });
        let shared_there = Arc::clone(&shared);
        let thread = thread::spawn(move || shared_there.accept(&listener, &config));
        Self {
            address,
            shared,
            thread: Some(thread),
        }
    }

    /// Returns the address.
    #[must_use]
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Returns the heads of all requests so far.
    #[must_use]
    pub fn requests(&self) -> Vec<String> {
        self.shared.requests.lock().unwrap().clone()
    }
}

impl Drop for TestRouter {
    fn drop(&mut self) {
        self.shared.is_over.store(true, Ordering::Relaxed);
        // The thread notices the end when it accepts a connection.
        drop(TcpStream::connect(self.address));
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

impl Shared {
    /// Serves each connection on a thread of its own, until the end of the test.
    fn accept(self: Arc<Self>, listener: &TcpListener, config: &Arc<ServerConfig>) {
        for stream in listener.incoming() {
            if self.is_over.load(Ordering::Relaxed) {
                return;
            }
            let tls = ServerConnection::new(Arc::clone(config)).unwrap();
            let client = StreamOwned::new(tls, stream.unwrap());
            let shared = Arc::clone(&self);
            // An error means that the client has left, or does not trust the certificate.
            thread::spawn(move || shared.serve(client));
        }
    }

    /// Serves the only request on a connection.
    fn serve(&self, mut client: Client) -> io::Result<()> {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            client.read_exact(&mut byte)?;
            head.extend(byte);
        }
        let head = String::from_utf8(head).map_err(io::Error::other)?;
        self.requests.lock().unwrap().push(head.clone());
        let authorization = format!("\r\nAuthorization: Bearer {}\r\n", self.token);
        if !head.contains(&authorization) {
            // A careless server repeats the token.
            return refuse(client, "401 Unauthorized", &head);
        }
        let (method, target) = head.split_once(' ').unwrap_or_default();
        let vm = self.vms.iter().find_map(|(path, socket)| {
            let rest = target.strip_prefix(path.as_str())?;
            rest.starts_with("/v1/").then_some((rest, socket))
        });
        let Some((rest, socket)) = vm else {
            return refuse(client, "502 Bad Gateway", "<html>no such VM</html>");
        };
        let mut api = UnixStream::connect(socket)?;
        api.write_all(format!("{method} {rest}").as_bytes())?;
        self.relay(client, api)
    }

    /// Forwards bytes in both directions until one side ends.
    fn relay(&self, mut client: Client, mut api: UnixStream) -> io::Result<()> {
        client.sock.set_nonblocking(true)?;
        api.set_nonblocking(true)?;
        let mut is_input_open = true;
        let mut buffer = vec![0; 16 << 10];
        while !self.is_over.load(Ordering::Relaxed) {
            let mut is_idle = true;
            if is_input_open && let Some(count) = read_some(&mut client, &mut buffer)? {
                write_all(&mut api, buffer.get(..count).unwrap_or_default())?;
                if count == 0 {
                    is_input_open = false;
                    api.shutdown(Shutdown::Write)?;
                }
                is_idle = false;
            }
            if let Some(count) = read_some(&mut api, &mut buffer)? {
                write_all(&mut client, buffer.get(..count).unwrap_or_default())?;
                if count == 0 {
                    client.conn.send_close_notify();
                    return write_all(&mut client, &[]);
                }
                is_idle = false;
            }
            if is_idle {
                thread::sleep(INTERVAL);
            }
        }
        Ok(())
    }
}

/// Refuses a request with a text for people instead of a Kiln error.
fn refuse(mut client: Client, status: &str, body: &str) -> io::Result<()> {
    let length = body.len();
    let response = format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\n\r\n{body}");
    client.write_all(response.as_bytes())?;
    client.conn.send_close_notify();
    client.flush()
}

/// Reads what is available. Returns nothing if there is no data yet.
fn read_some(source: &mut impl Read, buffer: &mut [u8]) -> io::Result<Option<usize>> {
    match source.read(buffer) {
        Ok(count) => Ok(Some(count)),
        Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error),
    }
}

/// Writes all bytes to a stream in non-blocking mode.
fn write_all(output: &mut impl Write, mut bytes: &[u8]) -> io::Result<()> {
    loop {
        let result = match bytes {
            [] => output.flush().map(|()| 0),
            bytes => output.write(bytes),
        };
        match result {
            Ok(_) if bytes.is_empty() => return Ok(()),
            Ok(count) => bytes = bytes.get(count..).unwrap_or_default(),
            Err(error) if error.kind() == ErrorKind::WouldBlock => thread::sleep(INTERVAL),
            Err(error) => return Err(error),
        }
    }
}
