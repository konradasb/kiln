//! Tests of a client whose connections the program opens.

use super::*;
use crate::{Child, Connector, ForkOptions, MigrationOptions};

/// A connector to a socket on this host, which stands for one on another host.
#[derive(Debug)]
struct Tunnel(PathBuf);

impl Connector for Tunnel {
    fn connect(&self, deadline: Option<Instant>) -> Result<UnixStream, Error> {
        assert!(deadline.is_none_or(|deadline| deadline > Instant::now()));
        UnixStream::connect(&self.0).map_err(|source| Error::HostNotReached {
            address: "tunnel".to_owned(),
            source,
        })
    }
}

/// Returns a client for the server of a test.
fn tunnelled(served: &Served) -> Client {
    let socket = served.client.socket().unwrap();
    Client::with_connector(Tunnel(socket.to_owned())).with_timeout(LONG)
}

#[test]
fn requests_use_the_connections_of_the_program() {
    let served = Served::start();
    let client = tunnelled(&served);
    assert_eq!(client.socket(), None);
    client.create(&request("/vmlinux").started()).unwrap();
    assert_eq!(client.vm("web").unwrap().state, VmState::Running);
    let mut hello = [0; 5];
    let mut console = client.console("web").unwrap();
    console.read_exact(&mut hello).unwrap();
    assert_eq!(&hello, b"hello");
}

#[test]
fn requests_with_open_files_are_refused() {
    let served = Served::start();
    let client = tunnelled(&served);
    client.create(&request("/vmlinux").started()).unwrap();
    let child = Child::new("web-1", socket());
    let forked = client.fork("web", vec![child], &ForkOptions::default());
    assert!(matches!(forked, Err(Error::FilesNotSent)));
}

#[test]
fn a_vm_moves_over_a_connection_of_the_program() {
    let (source, destination) = (Served::start(), Served::start());
    let request = request("/vmlinux").started();
    source.client.create(&request).unwrap();
    let options = MigrationOptions::default();
    let vm = source
        .client
        .migrate("web", &tunnelled(&destination), &options);
    assert_eq!(vm.unwrap().state, VmState::Stopped);
    assert_eq!(destination.client.vms().unwrap().len(), 1);
}

#[test]
fn no_connection_is_opened_after_a_cancellation() {
    let (cancellation, trigger) = io::pipe().unwrap();
    let client = Client::with_connector(Tunnel("/nonexistent".into()));
    let error = client.vms().unwrap_err();
    assert!(matches!(error, Error::HostNotReached { .. }), "{error}");
    let client = client.with_cancellation(cancellation);
    drop(trigger);
    let error = client.vms().unwrap_err();
    assert!(matches!(error, Error::Cancelled), "{error}");
}
