//! A gateway in a process that has no file descriptors left. The limit applies to the whole
//! process, so this test has a program of its own.

use std::net::{Ipv4Addr, TcpStream};
use std::os::unix::net::UnixListener;
use std::thread;
use std::time::Duration;

use kiln_test_files::TestDirectory;
use kiln_tls::TestAuthority;
use kiln_tls_gateway::{Gateway, VmPresence};
use rustix::event::poll;
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// Waits until the listener has a client. The host can report the connection to the client earlier.
fn wait_for_client(gateway: &Gateway) {
    let mut listener: Vec<_> = gateway.files().take(1).collect();
    assert_eq!(poll(&mut listener, None), Ok(1));
}

#[test]
fn a_gateway_without_file_descriptors_waits_before_it_accepts_again() {
    let directory = TestDirectory::new("gateway-limit");
    let credentials = TestAuthority::default().write_host_credentials(&directory);
    let socket = directory.join("api");
    let _vm = UnixListener::bind(&socket).unwrap();
    let anywhere = (Ipv4Addr::LOCALHOST, 0).into();
    let mut gateway = Gateway::open(anywhere, &credentials, &socket).unwrap();
    let address = gateway.address().unwrap();
    let first = TcpStream::connect(address).unwrap();
    wait_for_client(&gateway);
    let limit = getrlimit(Resource::Nofile);
    // The standard streams are open, so no further descriptor is available.
    let exhausted = Rlimit {
        current: Some(3),
        ..limit
    };

    setrlimit(Resource::Nofile, exhausted).unwrap();
    let presence = gateway.serve();
    let (files, timeout) = (gateway.files().count(), gateway.timeout());
    setrlimit(Resource::Nofile, limit).unwrap();

    assert_eq!(presence, VmPresence::Present);
    // The listener is still ready, so a poll of it would return at once.
    assert_eq!(files, 1, "only the connection to the VM");
    let timeout = timeout.unwrap();
    assert!(timeout <= Duration::from_millis(100), "{timeout:?}");
    thread::sleep(timeout + Duration::from_millis(10));
    assert_eq!(gateway.files().count(), 2);
    // macOS has disconnected the first client.
    drop(first);
    let _second = TcpStream::connect(address).unwrap();
    wait_for_client(&gateway);
    gateway.serve();
    assert!(
        gateway.files().count() > 2,
        "the second client is connected"
    );
}
