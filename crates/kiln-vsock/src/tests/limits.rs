//! Tests of the limits of the device, and of guests and host programs that end early.

use kiln_confinement::ThreadKind;
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

use super::guest::{EVENT_QUEUE, RECEIVE_QUEUE, ROOM_COUNT, TRANSMIT_QUEUE};
use super::*;

/// The maximum number of connections of a device.
const MAX_CONNECTIONS: u32 = 1024;

/// The number of queued resets that stops the processing of packets from the guest.
const MAX_RESETS: u64 = 256;

/// Both directions of a connection.
const BOTH: u32 = NO_MORE_SENT | NO_MORE_RECEIVED;

/// Lets this process open a file for each connection. The usual limit is 1024.
fn allow_many_files() {
    let limit = getrlimit(Resource::Nofile);
    let raised = Rlimit {
        current: limit.maximum,
        ..limit
    };
    setrlimit(Resource::Nofile, raised).unwrap();
}

/// Sends data on a connection until the socket of the host program is full, and data remains in the
/// buffer of the device. Returns the number of bytes.
fn fill_buffer(guest: &mut Guest, ports: Ports) -> u32 {
    let mut sent = 0;
    loop {
        guest.send_data(ports, &[3; 0x1000]);
        sent += 0x1000;
        guest.send(ports, Operation::CreditRequest);
        if guest.packet().header.credit().forwarded < sent {
            return sent;
        }
    }
}

#[test]
fn the_number_of_connections_is_limited() {
    allow_many_files();
    let directory = Directory::new();
    let listener = UnixListener::bind(directory.path("host")).unwrap();
    let mut guest = Guest::start(&directory);
    let ports = |guest| Ports { guest, ..PORTS };
    let mut accepted = Vec::new();
    for port in 0..MAX_CONNECTIONS {
        guest.send(ports(port), Operation::Request);
        guest.expect(Operation::Response);
        // On macOS, the queue of the kernel is shorter than this limit.
        accepted.push(listener.accept().unwrap());
    }
    // Neither side can open another connection.
    guest.send(ports(MAX_CONNECTIONS), Operation::Request);
    let refused = guest.expect(Operation::Reset).ports_to_guest();
    assert_eq!(refused, ports(MAX_CONNECTIONS));
    let mut program = HostProgram::connect(&directory.path("guest"));
    assert_eq!(program.line(), "refused too-many-connections\n");
    assert_eq!(program.line(), "");
    assert_eq!(guest.activity().connections, u64::from(MAX_CONNECTIONS));

    // The end of a connection makes room for another.
    guest.send(ports(5), Operation::Reset);
    guest.send(ports(MAX_CONNECTIONS), Operation::Request);
    guest.expect(Operation::Response);
}

#[test]
fn a_new_connection_replaces_the_oldest_silent_program() {
    allow_many_files();
    let directory = Directory::new();
    let listener = UnixListener::bind(directory.path("host")).unwrap();
    let mut guest = Guest::start(&directory);
    let silent = (0..MAX_CONNECTIONS).map(|count| {
        if count % 64 == 0 {
            // On macOS, the queue of the kernel is shorter than the limit.
            thread::sleep(Duration::from_millis(5));
        }
        let mut program = HostProgram::connect(&directory.path("guest"));
        program.send(b"connect");
        program
    });
    let mut silent: Vec<_> = silent.collect();

    let mut program = directory.connect(PORT);
    guest.accept();
    assert_eq!(program.line(), "connected\n");
    assert_eq!(silent[0].line(), "refused too-many-connections\n");
    guest.send(PORTS, Operation::Request);
    guest.expect(Operation::Response);
    let _accepted = listener.accept().unwrap();
    assert_eq!(silent[1].line(), "refused too-many-connections\n");
    // The others can still complete their line.
    silent[2].send(format!(" {PORT}\n").as_bytes());
    guest.accept();
    assert_eq!(silent[2].line(), "connected\n");
}

#[test]
fn reserved_file_descriptors_are_not_used() {
    let directory = Directory::new();
    let listener = UnixListener::bind(directory.path("host")).unwrap();
    let worker = Worker::start_with_host_sockets(ThreadKind::Worker, "test").unwrap();
    let settings = VsockSettings {
        // All descriptors are reserved.
        descriptors: GuestDescriptors::of_limit(Some(0)),
        ..directory.settings()
    };
    let origin = SessionOrigin::NewDriver;
    let mut guest = Guest::start_with(Arc::new(worker), origin, &directory, settings);
    guest.send(PORTS, Operation::Request);
    guest.expect(Operation::Reset);
    // The device has closed its end.
    let (mut stream, _) = listener.accept().unwrap();
    assert_eq!(stream.read(&mut [0]).unwrap(), 0);
    let mut program = HostProgram::connect(&directory.path("guest"));
    assert_eq!(program.line(), "refused too-many-connections\n");
}

#[test]
fn a_guest_without_receive_buffers_cannot_queue_unlimited_resets() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let ports = |guest| Ports { host: 1, guest };
    let count = u32::try_from(ROOM_COUNT + MAX_RESETS).unwrap();
    // The test does not take the packets, so the receive buffers are used up.
    for port in 0..count {
        guest.send(ports(port), Operation::Request);
    }
    let header = Header::from_guest(CID, ports(count), Operation::Request);
    guest.queue_raw(header.as_bytes(), &[]);
    thread::sleep(Duration::from_millis(20));
    let answers = guest.device.drivers[TRANSMIT_QUEUE].take_used().unwrap();
    assert_eq!(answers, []);
    // With receive buffers, the device continues, and no reset is missing.
    for port in 0..=count {
        assert_eq!(guest.expect(Operation::Reset).ports_to_guest(), ports(port));
    }
    guest.device.answers(TRANSMIT_QUEUE, 1);
}

#[test]
fn the_end_of_a_connection_keeps_the_waiting_data_of_others() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let [(mut ending, ended), (mut program, ports)] = [(); 2].map(|()| {
        let mut program = directory.connect(PORT);
        let ports = guest.accept();
        assert_eq!(program.line(), "connected\n");
        (program, ports)
    });
    // The resets use up the receive buffers, so the data of both programs has to wait.
    let count = u32::try_from(ROOM_COUNT).unwrap();
    for port in 0..count {
        guest.send(
            Ports {
                host: 1,
                guest: port,
            },
            Operation::Request,
        );
    }
    ending.send(b"first");
    program.send(b"second");
    thread::sleep(Duration::from_millis(20));
    guest.send(ended, Operation::Reset);
    for _ in 0..count {
        guest.expect(Operation::Reset);
    }
    let packet = guest.packet();
    assert_eq!(packet.header.ports_to_guest(), ports);
    assert_eq!(packet.data, b"second");
}

#[test]
fn a_receive_buffer_without_room_for_data_is_reported() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    guest.device.ask(RECEIVE_QUEUE, &[], &[(guest::EVENT, 44)]);
    // The other buffers come first.
    for _ in 0..=ROOM_COUNT {
        guest.queue_raw(
            Header::from_guest(CID, PORTS, Operation::Request).as_bytes(),
            &[],
        );
    }
    guest.device.wait_until_broken();
}

#[test]
fn a_host_program_can_end_at_any_time() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    // Before the guest accepts the connection.
    let program = directory.connect(PORT);
    let ports = guest.expect(Operation::Request).ports_to_guest();
    drop(program);
    assert_eq!(guest.expect(Operation::Reset).ports_to_guest(), ports);
    // The answer of the guest can cross the reset.
    guest.send(ports, Operation::Response);
    assert_eq!(guest.expect(Operation::Reset).ports_to_guest(), ports);

    // With data in the buffer of the device.
    let program = directory.connect(PORT);
    let ports = guest.accept();
    fill_buffer(&mut guest, ports);
    drop(program);
    let packets = iter::repeat_with(|| guest.packet());
    let mut ends = packets.filter(|packet| packet.operation() != Operation::CreditUpdate);
    let end = ends.next().unwrap();
    drop(ends);
    assert_eq!(end.header.ports_to_guest(), ports);
    // Only Linux reports that the program has not read all data.
    if end.operation() == Operation::Shutdown {
        guest.send(ports, Operation::Reset);
    } else {
        assert_eq!(end.operation(), Operation::Reset);
    }

    // With such data, after the guest has closed the connection. The guest expects no packet.
    let program = directory.connect(PORT);
    let ports = guest.accept();
    fill_buffer(&mut guest, ports);
    guest.send_with(ports, Operation::Shutdown, BOTH, &[]);
    guest.send(ports, Operation::Reset);
    drop(program);
    guest.expect_nothing();
    assert_eq!(guest.activity().connections, 0);
}

#[test]
fn programs_that_end_within_the_request_line_keep_no_place() {
    allow_many_files();
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    for _ in 0..=MAX_CONNECTIONS {
        let mut program = HostProgram::connect(&directory.path("guest"));
        program.send(b"connect 10");
    }
    let mut program = directory.connect(PORT);
    guest.accept();
    assert_eq!(program.line(), "connected\n");
}

/// A guest that hangs does not answer, for example to the health checks of its operator.
#[test]
fn programs_that_end_before_the_answer_of_the_guest_keep_no_place() {
    allow_many_files();
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    for _ in 0..=MAX_CONNECTIONS {
        let program = directory.connect(PORT);
        let ports = guest.expect(Operation::Request).ports_to_guest();
        drop(program);
        assert_eq!(guest.expect(Operation::Reset).ports_to_guest(), ports);
    }
    // The same applies if the guest takes no packets, and thus not even the request.
    let count = u32::try_from(ROOM_COUNT).unwrap() + MAX_CONNECTIONS;
    for _ in 0..count {
        drop(directory.connect(PORT));
    }
    let port = PORT + 1;
    let mut program = directory.connect(port);
    let request = iter::repeat_with(|| guest.packet().header)
        .find(|header| header.ports_to_guest().guest == port);
    guest.send(request.unwrap().ports_to_guest(), Operation::Response);
    assert_eq!(program.line(), "connected\n");
}

#[test]
fn a_passed_program_that_has_ended_is_not_served() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let (near, far) = UnixStream::pair().unwrap();
    drop(far);
    guest.device.device.add_host_program(near, b"welcome\n");
    guest.expect_nothing();
}

/// Starts a device whose driver has enabled all queues except `missing`.
fn start_without(missing: usize, directory: &Directory) -> Guest {
    let guest = Guest::start_as(SessionOrigin::Resumed, directory);
    let mut queues = guest.device.stop();
    queues.retain(|active| active.index != missing);
    guest.device.resume(queues);
    guest
}

#[test]
fn a_driver_can_omit_queues() {
    // The device cannot send the reset event of a restored guest, but still serves connections.
    let directory = Directory::new();
    let mut guest = start_without(EVENT_QUEUE, &directory);
    let mut program = directory.connect(PORT);
    guest.accept();
    assert_eq!(program.line(), "connected\n");

    for missing in [RECEIVE_QUEUE, TRANSMIT_QUEUE] {
        let directory = Directory::new();
        let mut guest = start_without(missing, &directory);
        let header = Header::from_guest(CID, PORTS, Operation::Request);
        guest.queue_raw(header.as_bytes(), &[]);
        guest.expect_nothing();
        assert!(!guest.device.signal.is_broken());
    }

    // A device without queues cannot work.
    drop(guest.device.stop());
    guest.device.try_to_resume(Vec::new()).unwrap_err();
}
