//! Tests of a client with an access token, with Kiln's own servers behind a simulated gateway.

use std::net::{Ipv4Addr, TcpListener};

use kiln_tls::TestAuthority;
use kiln_tls_gateway::TestRouter;
use rustls::{ServerConnection, StreamOwned};

use super::remote::PATIENCE;
use super::*;
use crate::{MigrationOptions, RemoteError};

/// The valid access token.
const TOKEN: &str = "hidden-1.a/b==";

/// Two VMs behind a gateway, with the paths `/first` and `/teams/second`.
struct Routed {
    gateway: TestRouter,
    first: Served,
    second: Served,
    authority: PathBuf,
    directory: PathBuf,
}

impl Routed {
    fn start() -> Self {
        let directory = socket();
        fs::create_dir(&directory).unwrap();
        let authority = TestAuthority::default();
        let (first, second) = (Served::start(), Served::start());
        let socket_of = |served: &Served| served.client.socket().unwrap().to_owned();
        let vms = vec![
            ("/first".to_owned(), socket_of(&first)),
            ("/teams/second".to_owned(), socket_of(&second)),
        ];
        Self {
            gateway: TestRouter::start(&authority, TOKEN, vms),
            first,
            second,
            authority: authority.write_bundle(&directory),
            directory,
        }
    }

    /// Returns a client for a path of the gateway.
    fn client(&self, path: &str, token: &str) -> Client {
        let credentials = TokenCredentials {
            token: token.to_owned(),
            host_authority: Some(self.authority.clone()),
        };
        let url = format!("https://{}{path}", self.gateway.address());
        let client = Client::remote_with_token(url, &credentials).unwrap();
        client.with_timeout(PATIENCE)
    }
}

impl Drop for Routed {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.directory).unwrap();
    }
}

#[test]
fn the_path_selects_the_vm() {
    let routed = Routed::start();
    let second = routed.client("/teams/second/", TOKEN);
    let vm = second.create(&request("/vmlinux").started()).unwrap();
    assert_eq!(second.vm(&vm.name).unwrap().state, VmState::Running);
    assert_eq!(routed.second.client.vms().unwrap().len(), 1);
    assert_eq!(routed.client("/first", TOKEN).vms().unwrap(), []);

    let requests = routed.gateway.requests();
    let address = routed.gateway.address();
    for head in &requests {
        assert!(head.contains(&format!("\r\nHost: {address}\r\n")), "{head}");
    }
    assert!(requests[0].starts_with("POST /teams/second/v1/vms HTTP/1.1\r\n"));

    let error = routed.client("/third", TOKEN).vms().unwrap_err();
    assert!(error.to_string().contains("HTTP status 502"), "{error}");
}

#[test]
fn streams_and_upgraded_connections_carry_the_token() {
    let routed = Routed::start();
    let client = routed.client("/first", TOKEN);
    client.create(&request_with_vsock()).unwrap();
    connect_to_ports(&client);

    let mut output = String::new();
    let mut console = client.console("web").unwrap();
    console.read_to_string(&mut output).unwrap();
    assert!(output.ends_with("hello "), "{output}");

    let mut events = client.events("web", None).unwrap();
    assert_eq!(events.next().unwrap().unwrap().change, Change::Created);

    // The simulated VM sends a text in place of a snapshot.
    let copy = routed.directory.join("stream");
    let output = fs::File::create(&copy).unwrap();
    let error = client.stream_snapshot("web", &output, &SnapshotOptions::default());
    assert!(matches!(error, Err(Error::SnapshotStream(_))), "{error:?}");
    assert!(fs::read_to_string(&copy).unwrap().starts_with("stream of "));

    let second = routed.client("/teams/second", TOKEN);
    let options = MigrationOptions::default();
    routed
        .first
        .client
        .migrate("web", &second, &options)
        .unwrap();
    assert_eq!(second.vms().unwrap().len(), 1);
}

#[test]
fn a_refused_token_is_not_repeated() {
    let routed = Routed::start();
    let client = routed.client("/first", "hidden-2");
    let error = client.vms().unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::AccessDenied));
    let upgraded = client.console("web").unwrap_err();
    assert!(matches!(upgraded, Error::AccessDenied), "{upgraded}");
    let text = format!("{error} {error:?} {client:?}");
    assert!(!text.contains("hidden"), "{text}");
}

#[test]
fn only_a_verified_host_receives_the_token() {
    let routed = Routed::start();
    let other = routed.directory.join("other");
    fs::create_dir(&other).unwrap();
    let credentials = TokenCredentials {
        token: TOKEN.to_owned(),
        host_authority: Some(TestAuthority::default().write_bundle(&other)),
    };
    let address = routed.gateway.address();
    let client = Client::remote_with_token(address.to_string(), &credentials).unwrap();
    let error = client.with_timeout(PATIENCE).vms().unwrap_err();
    assert!(matches!(error, Error::HostNotReached { .. }), "{error}");
    assert_eq!(routed.gateway.requests(), Vec::<String>::new());

    let error = Client::remote_with_token(format!("http://{address}"), &credentials).unwrap_err();
    assert!(matches!(error, RemoteError::InvalidAddress(_)), "{error}");
}

#[test]
fn a_redirection_is_not_followed() {
    let directory = socket();
    fs::create_dir(&directory).unwrap();
    let authority = TestAuthority::default();
    let config = Arc::new(authority.public_server_config());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let credentials = TokenCredentials {
        token: TOKEN.to_owned(),
        host_authority: Some(authority.write_bundle(&directory)),
    };
    let client = Client::remote_with_token(address.to_string(), &credentials).unwrap();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut stream = StreamOwned::new(ServerConnection::new(config).unwrap(), stream);
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        let response = format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: https://{address}/\r\n\
             Content-Length: 0\r\n\r\n"
        );
        stream.write_all(response.as_bytes()).unwrap();
        // A second connection would be a request to the new location.
        listener.set_nonblocking(true).unwrap();
        let _ = stream.read(&mut [0]);
        assert!(listener.accept().is_err());
    });
    let error = client.with_timeout(PATIENCE).vms().unwrap_err();
    assert!(error.to_string().contains("HTTP status 307"), "{error}");
    server.join().unwrap();
    fs::remove_dir_all(directory).unwrap();
}
