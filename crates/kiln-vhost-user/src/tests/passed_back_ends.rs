//! Tests of back ends to which a client has connected.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::{io, thread};

use kiln_confinement::ThreadKind;

use super::*;
use crate::{BackEndConnector, PassedBackEnd};

/// Returns a connection to the back end at `path`, as a client passes it.
fn passed(path: &Path) -> PassedBackEnd {
    let connection = UnixStream::connect(path).unwrap();
    connection.set_nonblocking(true).unwrap();
    PassedBackEnd {
        connection: connection.into(),
        directory: directory(),
        connector: connector(),
    }
}

/// Opens the directory of all sockets.
fn directory() -> OwnedFd {
    File::open(env::temp_dir()).unwrap().into()
}

/// Returns a connector that finds the directory by its path. The thread of the device may not
/// create sockets, so another thread connects in place of the ring server.
fn connector() -> BackEndConnector {
    let (requests, received) = channel::<(PathBuf, Sender<io::Result<OwnedFd>>)>();
    thread::spawn(move || {
        for (path, answer) in received {
            let connection = UnixStream::connect(path).and_then(|connection| {
                connection.set_nonblocking(true)?;
                Ok(connection.into())
            });
            answer.send(connection).unwrap();
        }
    });
    Box::new(move |_, name| {
        let (answer, connection) = channel();
        let path = env::temp_dir().join(name);
        requests.send((path, answer)).unwrap();
        connection.recv().unwrap()
    })
}

#[test]
fn a_passed_back_end_can_be_replaced() {
    let path = socket("passed");
    let back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let settings = settings(path.clone(), DeviceKind::Block);
    let device = VhostUser::with_passed_back_end(settings, passed(&path)).unwrap();
    let accepted = device.features();
    let mut device = DeviceUnderTest::start(device, accepted);
    read_sector(&mut device, 0, 3);
    device.answers(0, 1);
    assert_sector(&device, 0, 3);
    assert_eq!(back_end.connection_count(), 1);

    drop(back_end);
    let _back_end = TestBackEnd::start(&path, disk(), FEATURES);
    read_sector(&mut device, 1, 4);
    device.answers(0, 1);
    assert_sector(&device, 1, 4);
}

#[test]
fn the_limit_of_the_handshake_does_not_apply_later() {
    let path = socket("handshake-limit");
    let back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let back_ends = BackEndSocket::at(path.clone());
    let mut connection = back_ends.connect().unwrap();
    let limit = Duration::from_secs(2);
    connection.finish_by(Instant::now().checked_add(limit));
    let settings = settings(path, DeviceKind::Block);
    let device = VhostUser::with_connection(settings, back_ends, connection, || {
        Worker::start_with_host_sockets(ThreadKind::DeviceClient, "test").map(Arc::new)
    });
    thread::sleep(limit);
    let mut device = DeviceUnderTest::start(device.unwrap(), FEATURES);
    read_sector(&mut device, 0, 1);
    device.answers(0, 1);
    assert_sector(&device, 0, 1);
    // The device did not have to connect again.
    assert_eq!(back_end.connection_count(), 1);
}

#[test]
fn unsuitable_files_are_refused() {
    let path = socket("unsuitable");
    let _back_end = TestBackEnd::start(&path, disk(), FEATURES);
    let blocking = UnixStream::connect(&path).unwrap();
    let not_a_socket = PassedBackEnd {
        connection: directory(),
        ..passed(&path)
    };
    let blocking = PassedBackEnd {
        connection: blocking.into(),
        ..passed(&path)
    };
    let not_a_directory = PassedBackEnd {
        directory: File::open("/dev/null").unwrap().into(),
        ..passed(&path)
    };
    for back_end in [not_a_socket, blocking, not_a_directory] {
        let settings = settings(path.clone(), DeviceKind::Block);
        let error = VhostUser::with_passed_back_end(settings, back_end).unwrap_err();
        assert!(matches!(error, BackEndError::Passed { .. }), "{error}");
    }
}
