//! Tests of the device with a simulated driver and a simulated file server.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

use kiln_virtio::DeviceUnderTest;

use super::*;

mod open_files;

const DATA: u64 = DeviceUnderTest::<SharedDirectory>::DATA;

/// The address of the reply buffer.
const REPLY: u64 = DATA + 0x1_0000;

/// The index of the request queue.
const REQUESTS: usize = 1;

/// Returns an active device, and the server's end of its connection.
fn shared_directory() -> (DeviceUnderTest<SharedDirectory>, UnixStream) {
    let worker = Arc::new(SharedDirectory::start_worker("test").unwrap());
    shared_directory_of(worker, GuestDescriptors::of_limit(None))
}

/// Returns an active device of this worker, and the server's end of its connection. The open files
/// of the guest can occupy `descriptors`.
fn shared_directory_of(
    worker: Arc<Worker>,
    descriptors: GuestDescriptors,
) -> (DeviceUnderTest<SharedDirectory>, UnixStream) {
    let (near, far) = UnixStream::pair().unwrap();
    let connection = Connection::new(near).unwrap();
    let device = SharedDirectory::new(worker, "code", connection, descriptors);
    (DeviceUnderTest::start(device, 0), far)
}

/// Returns a request with this number and this total size, which is at least 40 bytes.
fn request(unique: u64, size: usize) -> Vec<u8> {
    let mut request: Vec<_> = (0..=u8::MAX).cycle().take(size).collect();
    request[8..16].copy_from_slice(&unique.to_ne_bytes());
    request
}

/// Receives a request, and returns it with the size of its reply buffer.
fn receive(server: &mut UnixStream) -> (Vec<u8>, u32) {
    let mut header = [0; size_of::<kiln_file_server::FrameHeader>()];
    server.read_exact(&mut header).unwrap();
    let field = |start: usize| u32::from_ne_bytes(header[start..start + 4].try_into().unwrap());
    let mut request = vec![0; usize::try_from(field(4)).unwrap()];
    server.read_exact(&mut request).unwrap();
    (request, field(8))
}

/// Sends a reply.
fn reply(server: &mut UnixStream, payload: &[u8]) {
    let size = u32::try_from(payload.len()).unwrap();
    // There is no attached file.
    server
        .write_all(&[size, 0].map(u32::to_ne_bytes).concat())
        .unwrap();
    server.write_all(payload).unwrap();
}

#[test]
fn the_registers_have_the_tag_and_one_queue() {
    let (guest, _server) = shared_directory();
    let mut registers = [0xff; 40];
    guest.device.read_configuration(0, &mut registers);
    assert_eq!(&registers[..5], b"code\0");
    assert_eq!(registers[36..], [1, 0, 0, 0]);
}

#[test]
fn a_request_in_many_buffers_arrives_complete() {
    let (mut guest, mut server) = shared_directory();
    let expected = request(1, 5000);
    guest.write(DATA, &expected);
    let parts = [(DATA, 40), (DATA + 40, 60), (DATA + 100, 4900)];
    guest.ask(REQUESTS, &parts, &[(REPLY, 16), (REPLY + 0x100, 300)]);
    let (request, capacity) = receive(&mut server);
    assert!(request == expected);
    assert_eq!(capacity, 316);
    reply(&mut server, &[7; 200]);
    assert_eq!(guest.answers(REQUESTS, 1)[0].1, 200);
    assert_eq!(guest.read(REPLY, 17), [vec![7; 16], vec![0]].concat());
    assert_eq!(
        guest.read(REPLY + 0x100, 185),
        [vec![7; 184], vec![0]].concat()
    );
    let expected = ShareActivity {
        requests: 1,
        sent: ByteSize::from_bytes(5000),
        received: ByteSize::from_bytes(200),
        failures: 0,
        is_server_running: true,
    };
    assert_eq!(guest.device.activity(), expected);
    // The exit of the server is visible before the next request.
    drop(server);
    assert!(!guest.device.activity().is_server_running);
}

#[test]
fn requests_in_flight_can_exceed_the_socket_buffer() {
    const COUNT: u64 = 20;
    const SIZE: u64 = 0x1_0000;
    let (mut guest, mut server) = shared_directory();
    for unique in 0..COUNT {
        // Each request has a different header and the same content.
        guest.write(DATA + 0x1000 + unique * 40, &request(unique, 40));
        let header = DATA + 0x1000 + unique * 40;
        guest.ask(
            REQUESTS,
            &[(header, 40), (DATA + 0x2000, SIZE - 40)],
            &[(REPLY, SIZE)],
        );
    }
    let payload = vec![3; usize::try_from(SIZE).unwrap()];
    for unique in 0..COUNT {
        let (request, _) = receive(&mut server);
        assert_eq!(request.len(), payload.len());
        assert_eq!(request[8..16], unique.to_ne_bytes());
        reply(&mut server, &payload);
    }
    let answers = guest.answers(REQUESTS, usize::try_from(COUNT).unwrap());
    assert!(answers.iter().all(|(_, size)| u64::from(*size) == SIZE));
}

#[test]
fn a_request_can_exceed_the_socket_buffer() {
    const PART: u64 = 0x1_0000;
    const PARTS: usize = 16;
    let (mut guest, mut server) = shared_directory();
    let size = usize::try_from(PART).unwrap() * PARTS;
    guest.write(DATA, &request(1, usize::try_from(PART).unwrap()));
    // All parts have the same content. No reply can arrive before the device has sent all of them.
    guest.ask(REQUESTS, &[(DATA, PART); PARTS], &[(REPLY, 16)]);
    let (request, _) = receive(&mut server);
    assert_eq!(request.len(), size);
    reply(&mut server, &[7; 16]);
    assert_eq!(guest.answers(REQUESTS, 1)[0].1, 16);
}

#[test]
fn a_reply_that_is_too_large_ends_the_connection() {
    let (mut guest, mut server) = shared_directory();
    guest.write(DATA, &request(5, 40));
    guest.ask(REQUESTS, &[(DATA, 40)], &[(REPLY, 64)]);
    receive(&mut server);
    reply(&mut server, &[7; 65]);
    assert_eq!(guest.answers(REQUESTS, 1)[0].1, 16);
    let expected = [
        &16_u32.to_ne_bytes()[..],
        &(-5_i32).to_ne_bytes(),
        &5_u64.to_ne_bytes(),
    ];
    assert_eq!(guest.read(REPLY, 16), expected.concat());
}

#[test]
fn requests_fail_after_the_server_has_exited() {
    let (mut guest, mut server) = shared_directory();
    guest.write(DATA, &request(1, 40));
    guest.ask(REQUESTS, &[(DATA, 40)], &[(REPLY, 64)]);
    receive(&mut server);
    drop(server);
    assert_eq!(guest.answers(REQUESTS, 1)[0].1, 16);
    // One request without a reply buffer, and one with it.
    guest.ask(0, &[(DATA, 40)], &[]);
    assert_eq!(guest.answers(0, 1)[0].1, 0);
    guest.ask(REQUESTS, &[(DATA, 40)], &[(REPLY, 64)]);
    assert_eq!(guest.answers(REQUESTS, 1)[0].1, 16);
    // A snapshot is still possible.
    assert_eq!(guest.stop().len(), 2);
    let state = guest.device.save_files(ByteSize::ZERO).unwrap();
    assert_eq!(state, SavedFiles::default());
    let expected = ShareActivity {
        requests: 0,
        sent: ByteSize::ZERO,
        received: ByteSize::ZERO,
        failures: 3,
        is_server_running: false,
    };
    assert_eq!(guest.device.activity(), expected);
}

#[test]
fn the_device_stops_after_the_last_reply() {
    let (mut guest, mut server) = shared_directory();
    guest.write(DATA, &request(1, 40));
    guest.ask(REQUESTS, &[(DATA, 40)], &[(REPLY, 64)]);
    receive(&mut server);
    let mut queues = guest.device.stop();
    let wait = std::time::Duration::from_millis(50);
    assert!(queues.wait(wait).is_none());
    reply(&mut server, &[7; 16]);
    assert_eq!(queues.wait(10 * wait).unwrap().len(), 2);
    assert_eq!(guest.answers(REQUESTS, 1)[0].1, 16);
}

#[test]
fn a_cancelled_stop_keeps_the_requests_in_flight() {
    let (mut guest, mut server) = shared_directory();
    guest.write(DATA, &request(1, 40));
    guest.ask(REQUESTS, &[(DATA, 40)], &[(REPLY, 64)]);
    receive(&mut server);
    let queues = guest.device.stop();
    // The device does not begin this request before the cancellation.
    guest.ask(REQUESTS, &[(DATA, 40)], &[(REPLY, 64)]);
    guest.device.cancel_stop(queues).unwrap();
    reply(&mut server, &[7; 16]);
    receive(&mut server);
    reply(&mut server, &[7; 16]);
    guest.answers(REQUESTS, 2);
}

#[test]
fn a_buffer_outside_ram_stops_only_the_driver() {
    let (mut guest, mut server) = shared_directory();
    guest.write(DATA, &request(1, 40));
    guest.ask(REQUESTS, &[(DATA, 40)], &[(REPLY, 64)]);
    receive(&mut server);
    guest.ask(REQUESTS, &[(DATA, 40)], &[(1 << 50, 64)]);
    guest.wait_until_broken();
    // The next driver does not receive the reply in flight.
    reply(&mut server, &[7; 16]);
    assert_eq!(guest.stop().len(), 2);
    assert!(!guest.device.connection.is_lost());
}
