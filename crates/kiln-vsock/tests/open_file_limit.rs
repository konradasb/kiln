//! A test of a device that cannot open further files. It changes the limit of its process, so it
//! must be the only test in this file.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;
use std::{env, process};

use kiln_event_loop::Worker;
use kiln_unix_socket::GuestDescriptors;
use kiln_virtio::DeviceUnderTest;
use kiln_vsock::{GuestCid, Vsock, VsockSettings, VsockSocket};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketType, connect, socket};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// The index of the queue for packets to the guest.
const RECEIVE_QUEUE: usize = 0;

/// The guest address of the buffer for a packet.
const PACKET: u64 = 0x8000;

#[test]
fn a_host_program_waits_until_a_file_is_available() {
    let path = env::temp_dir().join(format!("kiln-vsock-files-{}", process::id()));
    let settings = VsockSettings {
        guest_cid: GuestCid::new(3).unwrap(),
        host_ports: BTreeMap::new(),
        descriptors: GuestDescriptors::of_limit(None),
    };
    let worker = Arc::new(Worker::start("test").unwrap());
    let device = Vsock::new(worker, VsockSocket::listen(&path).unwrap(), settings).unwrap();
    let mut guest = DeviceUnderTest::start(device, 0);
    // The device reads from host programs only while the guest offers a buffer for a packet.
    guest.ask(RECEIVE_QUEUE, &[], &[(PACKET, 0x1000)]);
    // The kernel accepts a connection before the device does.
    let program = socket(AddressFamily::UNIX, SocketType::STREAM, None).unwrap();
    let limit = getrlimit(Resource::Nofile);
    // The standard streams are open, so no further descriptor is available.
    let exhausted = Rlimit {
        current: Some(3),
        ..limit
    };
    setrlimit(Resource::Nofile, exhausted).unwrap();
    connect(&program, &SocketAddrUnix::new(&path).unwrap()).unwrap();
    let mut program = UnixStream::from(program);
    program.write_all(b"hello\n").unwrap();
    program
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    let mut reply = String::new();
    let mut program = BufReader::new(program);
    let early = program.read_line(&mut reply);

    setrlimit(Resource::Nofile, limit).unwrap();
    program
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    // No other program connects, so only the device itself can cause the next attempt.
    let late = program.read_line(&mut reply);
    early.unwrap_err();
    late.unwrap();
    assert_eq!(reply, "refused invalid-request\n");
}
