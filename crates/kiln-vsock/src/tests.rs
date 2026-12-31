//! Tests of the device with a simulated driver.

use std::fs::File;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener};
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Duration;
use std::{iter, thread};

#[cfg(target_os = "linux")]
use kiln_confinement::{Confinement, ThreadKind};
use kiln_units::ByteSize;
use kiln_unix_socket::connect_now;
use kiln_virtio::SessionOrigin;
use proptest::prelude::*;

use crate::packet::{Credit, Header, NO_MORE_RECEIVED, NO_MORE_SENT, Operation, Ports};
use crate::*;

mod guest;
mod limits;
mod turns;

use guest::{CID, Directory, Guest, HostProgram, MAPPED_PORT};

/// A port of the guest.
const PORT: u32 = 1024;

const PORTS: Ports = Ports {
    host: MAPPED_PORT,
    guest: PORT,
};

#[test]
fn only_a_listening_stream_socket_can_be_passed() {
    let directory = Directory::new();
    let path = directory.path("passed");
    let listener = UnixListener::bind(&path).unwrap();
    drop(VsockSocket::from_passed(listener.into()).unwrap());
    // The path of a passed socket is not removed.
    assert!(path.exists());
    let (connected, _peer) = UnixStream::pair().unwrap();
    let file = File::open("/dev/null").unwrap();
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    for other in [OwnedFd::from(connected), file.into(), tcp.into()] {
        assert!(VsockSocket::from_passed(other).is_err());
    }
}

#[test]
fn a_host_program_communicates_with_the_guest() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut program = directory.connect(PORT);
    // The program can send data before the reply.
    program.send(b"early");
    let ports = guest.accept();
    assert_eq!(ports.guest, PORT);
    assert_eq!(program.line(), "connected\n");
    let packet = guest.packet();
    assert_eq!(
        (packet.operation(), &packet.data[..]),
        (Operation::Data, &b"early"[..])
    );
    guest.send_data(ports, b"hello\n");
    guest.send_data(ports, b"again\n");
    assert_eq!(program.line(), "hello\n");
    assert_eq!(program.line(), "again\n");

    // A second connection to the same guest port has another host port.
    let _other = directory.connect(PORT);
    assert_ne!(guest.accept(), ports);
    let expected = VsockActivity {
        connections: 2,
        begun_by_guest: 0,
        begun_by_host: 2,
        received: ByteSize::from_bytes(5),
        sent: ByteSize::from_bytes(12),
    };
    assert_eq!(guest.activity(), expected);
}

#[test]
fn a_host_program_receives_the_reason_of_a_refusal() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut program = directory.connect(PORT);
    let ports = guest.expect(Operation::Request).ports_to_guest();
    guest.send(ports, Operation::Reset);
    assert_eq!(program.line(), "refused port-closed\n");
    assert_eq!(program.line(), "");

    let mut program = HostProgram::connect(&directory.path("guest"));
    program.send(b"CONNECT 1024\n");
    assert_eq!(program.line(), "refused invalid-request\n");
    // A program that disconnects early has no effect.
    drop(HostProgram::connect(&directory.path("guest")));
    guest.expect_nothing();
}

#[test]
fn the_guest_can_connect_only_to_configured_ports() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    // The socket does not exist yet.
    guest.send(PORTS, Operation::Request);
    assert_eq!(guest.expect(Operation::Reset).ports_to_guest(), PORTS);
    let other = Ports { host: 1, guest: 2 };
    guest.send(other, Operation::Request);
    assert_eq!(guest.expect(Operation::Reset).ports_to_guest(), other);

    let listener = UnixListener::bind(directory.path("host")).unwrap();
    guest.send(PORTS, Operation::Request);
    assert_eq!(guest.expect(Operation::Response).ports_to_guest(), PORTS);
    let mut program = HostProgram::new(listener.accept().unwrap().0);
    program.send(b"hello");
    assert_eq!(guest.packet().data, b"hello");
    // A repeated request resets the connection.
    guest.send(PORTS, Operation::Request);
    guest.expect(Operation::Reset);
    assert_eq!(program.line(), "");
}

#[test]
fn the_guest_can_report_an_exit_code() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    assert_eq!(FIRST_EXIT_PORT, kiln_agent_protocol::FIRST_EXIT_PORT);
    let mut report = |port| {
        let ports = Ports {
            host: port,
            guest: PORT,
        };
        guest.send(ports, Operation::Request);
        assert_eq!(guest.expect(Operation::Reset).ports_to_guest(), ports);
        guest.reported_exit_code()
    };
    assert_eq!(report(FIRST_EXIT_PORT - 1), None);
    assert_eq!(report(FIRST_EXIT_PORT + 256), None);
    assert_eq!(report(FIRST_EXIT_PORT + 255), Some(255));
    assert_eq!(report(FIRST_EXIT_PORT), Some(0));
    assert_eq!(report(1), Some(0));
    // Linux resets the device before it powers the machine off.
    guest.device.device.forget_driver();
    assert_eq!(guest.reported_exit_code(), Some(0));
    // A pause does not discard the report, but the next boot does.
    guest.device.resume(guest.device.stop());
    assert_eq!(guest.reported_exit_code(), Some(0));
    guest.device.device.start(Session {
        origin: SessionOrigin::NewDriver,
        features: 0,
        queues: guest.device.stop(),
        signal: Arc::clone(&guest.device.signal),
    });
    assert_eq!(guest.reported_exit_code(), None);
}

#[test]
fn an_exit_code_can_be_forgotten_without_a_driver() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let ports = Ports {
        host: FIRST_EXIT_PORT + 3,
        guest: PORT,
    };
    guest.send(ports, Operation::Request);
    guest.expect(Operation::Reset);
    assert_eq!(guest.reported_exit_code(), Some(3));
    guest.device.device.forget_exit_code();
    assert_eq!(guest.reported_exit_code(), None);
}

#[test]
fn a_host_program_that_does_not_accept_blocks_no_others() {
    let directory = Directory::new();
    let path = directory.path("host");
    let listener = UnixListener::bind(&path).unwrap();
    // The queue has a few more places than this number, depending on the system.
    rustix::net::listen(&listener, 1).unwrap();
    let mut guest = Guest::start(&directory);
    let ports = |guest| Ports { guest, ..PORTS };
    guest.send(ports(1), Operation::Request);
    guest.expect(Operation::Response);
    let _queued: Vec<_> = iter::from_fn(|| connect_now(&path).ok()).collect();
    guest.send(ports(2), Operation::Request);
    assert_eq!(guest.expect(Operation::Reset).ports_to_guest(), ports(2));
    // The device still serves others.
    let mut program = directory.connect(PORT);
    guest.accept();
    assert_eq!(program.line(), "connected\n");
}

#[test]
fn the_guest_cannot_connect_as_a_host_program() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut program = directory.connect(PORT);
    let ports = guest.accept();
    assert_eq!(program.line(), "connected\n");
    // Use another guest port with the host port of the program.
    let other = Ports {
        guest: ports.guest + 1,
        ..ports
    };
    guest.send(other, Operation::Request);
    assert_eq!(guest.expect(Operation::Reset).ports_to_guest(), other);
    guest.send_data(ports, b"still here\n");
    assert_eq!(program.line(), "still here\n");
}

#[test]
fn the_device_respects_the_credit_of_the_guest() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    guest.credit.allocated = 100;
    let mut program = directory.connect(PORT);
    let ports = guest.accept();
    program.send(&[1; 250]);
    assert_eq!(guest.packet().data, [1; 100]);
    // The device requests credit once, and continues after an update.
    guest.expect(Operation::CreditRequest);
    guest.send(ports, Operation::CreditUpdate);
    guest.expect_nothing();
    guest.credit.forwarded = 60;
    guest.send(ports, Operation::CreditUpdate);
    assert_eq!(guest.packet().data, [1; 60]);
    guest.expect(Operation::CreditRequest);
    guest.credit.forwarded = 160;
    guest.send(ports, Operation::CreditUpdate);
    assert_eq!(guest.packet().data, [1; 90]);
    // The device answers a credit request.
    guest.send(ports, Operation::CreditRequest);
    assert_eq!(
        guest.expect(Operation::CreditUpdate).credit().allocated,
        65536
    );
}

#[test]
fn a_guest_that_exceeds_its_credit_is_disconnected() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut program = directory.connect(PORT);
    let ports = guest.accept();
    let mut sent = 0;
    // The host program reads nothing, so first the socket and then the buffer fill up. This guest
    // ignores the credit.
    while guest
        .packet_so_far()
        .is_none_or(|packet| packet.operation() != Operation::Reset)
    {
        guest.send_data(ports, &[2; 0x1000]);
        sent += 0x1000;
        assert!(sent < 1 << 24, "the device accepts unlimited data");
    }
    let mut received = Vec::new();
    program.0.read_to_end(&mut received).unwrap();
    assert!(received.len() < sent);
}

#[test]
fn a_host_program_can_receive_after_its_own_shutdown() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut program = directory.connect(PORT);
    let ports = guest.accept();
    program.send(b"last");
    program.0.get_ref().shutdown(Shutdown::Write).unwrap();
    assert_eq!(guest.packet().data, b"last");
    assert_eq!(guest.expect(Operation::Shutdown).flags, NO_MORE_SENT);
    guest.send_data(ports, b"answer\n");
    assert_eq!(program.line(), "connected\n");
    assert_eq!(program.line(), "answer\n");
    drop(program);
    let both = NO_MORE_SENT | NO_MORE_RECEIVED;
    assert_eq!(guest.expect(Operation::Shutdown).flags, both);
    guest.send(ports, Operation::Reset);
    guest.expect_nothing();
}

#[test]
fn a_guest_can_end_each_direction_separately() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut program = directory.connect(PORT);
    let ports = guest.accept();
    assert_eq!(program.line(), "connected\n");
    guest.send_with(ports, Operation::Shutdown, NO_MORE_SENT, &[]);
    assert_eq!(program.line(), "");
    program.send(b"answer");
    assert_eq!(guest.packet().data, b"answer");
    // The guest has announced that it sends no more.
    guest.send_data(ports, b"?");
    guest.expect(Operation::Reset);

    let mut program = directory.connect(PORT);
    let ports = guest.accept();
    guest.send_with(ports, Operation::Shutdown, NO_MORE_RECEIVED, &[]);
    guest.send_data(ports, b"more\n");
    assert_eq!(program.line(), "connected\n");
    assert_eq!(program.line(), "more\n");
    // On macOS, a program does not notice that nobody receives its data.
    let written = program.0.get_mut().write_all(b"?");
    assert_eq!(written.is_err(), cfg!(target_os = "linux"));
}

#[test]
fn a_reset_without_a_shutdown_discards_buffered_data() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut program = directory.connect(PORT);
    let ports = guest.accept();
    let (_, forwarded) = guest.send_more_than_the_socket_accepts(ports);
    guest.send(ports, Operation::Reset);
    assert_eq!(program.line(), "connected\n");
    let mut received = Vec::new();
    program.0.read_to_end(&mut received).unwrap();
    assert_eq!(received.len(), usize::try_from(forwarded).unwrap());
}

#[test]
fn a_guest_answers_a_request_once_and_before_its_data() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let _early = directory.connect(PORT);
    let ports = guest.expect(Operation::Request).ports_to_guest();
    guest.send_data(ports, b"early");
    guest.expect(Operation::Reset);

    let _program = directory.connect(PORT);
    let ports = guest.accept();
    guest.send(ports, Operation::Response);
    guest.expect(Operation::Reset);
}

#[test]
fn the_last_data_of_a_host_program_arrives_although_it_reads_no_more() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut program = directory.connect(PORT);
    let ports = guest.expect(Operation::Request).ports_to_guest();
    let credit = std::mem::take(&mut guest.credit);
    guest.send(ports, Operation::Response);
    assert_eq!(program.line(), "connected\n");
    program.send(b"last");
    guest.expect(Operation::CreditRequest);
    drop(program);
    for _ in 0..40 {
        // This is more than the credit of the device, which counts discarded data as forwarded.
        guest.send_data(ports, &[3; 0x1000]);
    }
    guest.credit = credit;
    guest.send(ports, Operation::CreditUpdate);
    let packet = iter::repeat_with(|| guest.packet());
    let mut packets = packet.filter(|packet| packet.operation() != Operation::CreditUpdate);
    assert_eq!(packets.next().unwrap().data, b"last");
    let end = packets.next().unwrap();
    assert_eq!(end.operation(), Operation::Shutdown, "{end:?}");
    drop(packets);
    // Nothing is left now.
    guest.send_data(ports, b"?");
    guest.expect(Operation::Reset);
}

#[test]
fn guest_data_arrives_after_the_guest_closed_the_connection() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut program = directory.connect(PORT);
    let ports = guest.accept();
    let (sent, _) = guest.send_more_than_the_socket_accepts(ports);
    let both = NO_MORE_SENT | NO_MORE_RECEIVED;
    guest.send_with(ports, Operation::Shutdown, both, &[]);
    guest.expect_nothing();
    // The guest resets the connection, like Linux after a timeout. Its port is available again.
    guest.send(ports, Operation::Reset);
    guest.send_data(ports, b"?");
    guest.expect(Operation::Reset);
    assert_eq!(program.line(), "connected\n");
    let mut received = Vec::new();
    program.0.read_to_end(&mut received).unwrap();
    assert_eq!(received.len(), usize::try_from(sent).unwrap());

    // Without buffered data, the connection ends immediately.
    let mut program = directory.connect(PORT);
    let ports = guest.accept();
    guest.send_with(ports, Operation::Shutdown, both, &[]);
    guest.expect(Operation::Reset);
    assert_eq!(program.line(), "connected\n");
    assert_eq!(program.line(), "");
}

#[test]
fn large_transfers_work_in_both_directions() {
    const SIZE: usize = 8 << 20;
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut program = directory.connect(PORT);
    let ports = guest.accept();
    assert_eq!(program.line(), "connected\n");
    let bytes: Vec<u8> = (0..=250).cycle().take(SIZE).collect();
    let expected = bytes.clone();
    let mut writer = program.0.get_ref().try_clone().unwrap();
    let writing = thread::spawn(move || writer.write_all(&bytes).unwrap());
    let reading = thread::spawn(move || {
        let mut received = vec![0; SIZE];
        program.0.read_exact(&mut received).unwrap();
        (program, received)
    });
    let mut received = Vec::new();
    let mut sent = 0;
    let mut host = Credit {
        allocated: 65536,
        forwarded: 0,
    };
    while received.len() < SIZE || sent < SIZE {
        let used = u32::try_from(sent).unwrap() - host.forwarded;
        if sent < SIZE && used + 0x1000 <= host.allocated {
            guest.send_data(ports, &expected[sent..sent + 0x1000]);
            sent += 0x1000;
            continue;
        }
        let packet = guest.packet();
        host = packet.header.credit();
        received.extend(packet.data);
        guest.credit.forwarded = u32::try_from(received.len()).unwrap();
        guest.send(ports, Operation::CreditUpdate);
    }
    writing.join().unwrap();
    assert!(received == expected);
    assert!(reading.join().unwrap().1 == expected);
}

#[test]
fn connections_survive_a_pause() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut program = directory.connect(PORT);
    let ports = guest.accept();
    assert_eq!(program.line(), "connected\n");
    for round in 0..20 {
        let queues = guest.device.stop();
        assert!(queues.iter().all(|active| active.queue.state().is_some()));
        // The data arrives while no task is active.
        program.send(&[round]);
        guest.device.resume(queues);
        assert_eq!(guest.packet().data, [round]);
        guest.send_data(ports, b"still here\n");
        assert_eq!(program.line(), "still here\n");
    }
}

/// The thread that resumes a VM starts the sessions of its devices. The filter of this thread does
/// not allow the end of a connection. macOS has no filters for single threads.
#[cfg(target_os = "linux")]
#[test]
fn the_control_thread_leaves_the_end_of_a_connection_to_the_worker() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut program = directory.connect(PORT);
    let ports = guest.accept();
    assert_eq!(program.line(), "connected\n");
    let (sent, forwarded) = guest.send_more_than_the_socket_accepts(ports);
    guest.send_with(ports, Operation::Shutdown, NO_MORE_SENT, &[]);
    let queues = guest.device.stop();
    // The socket then has space for the rest, which only the next session can write.
    let mut received = vec![0; usize::try_from(forwarded).unwrap()];
    program.0.read_exact(&mut received).unwrap();
    let device = &guest.device;
    thread::scope(|scope| {
        scope.spawn(|| {
            let confinement = Confinement::new(ThreadKind::Control).unwrap();
            confinement.apply().unwrap();
            device.resume(queues);
        });
    });
    program.0.read_to_end(&mut received).unwrap();
    assert_eq!(received.len(), usize::try_from(sent).unwrap());
}

#[test]
fn connections_end_with_their_driver() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut program = directory.connect(PORT);
    guest.accept();
    assert_eq!(program.line(), "connected\n");
    let _ = guest.device.stop();
    guest.device.device.forget_driver();
    assert_eq!(program.line(), "");
}

#[test]
fn a_passed_connection_is_equivalent_to_one_to_the_socket() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut program = guest.pass_host_program(b"welcome\n");
    assert_eq!(program.line(), "welcome\n");
    guest.expect_nothing();
    program.send(format!("connect {PORT}\n").as_bytes());
    let ports = guest.accept();
    assert_eq!(program.line(), "connected\n");
    guest.send_data(ports, b"hello\n");
    assert_eq!(program.line(), "hello\n");

    // A connection that arrives while no task is active is served by the next one.
    let queues = guest.device.stop();
    let mut late = guest.pass_host_program(b"");
    late.send(format!("connect {PORT}\n").as_bytes());
    guest.device.resume(queues);
    guest.accept();
    assert_eq!(late.line(), "connected\n");
}

#[test]
fn the_number_of_waiting_connections_is_limited() {
    let directory = Directory::new();
    // The driver never processes the reset event, so the device accepts no program.
    let guest = Guest::start_as(SessionOrigin::Resumed, &directory);
    let _waiting: Vec<_> = (0..128).map(|_| guest.pass_host_program(b"")).collect();
    let mut refused = guest.pass_host_program(b"welcome\n");
    assert_eq!(refused.line(), "welcome\n");
    assert_eq!(refused.line(), "refused too-many-connections\n");
    assert_eq!(refused.line(), "");
}

#[test]
fn a_restored_guest_receives_a_reset_event() {
    let directory = Directory::new();
    let mut guest = Guest::start_as(SessionOrigin::Resumed, &directory);
    let mut program = directory.connect(PORT);
    // The first buffer receives the event. The second one shows that the driver has processed it.
    guest.add_event_buffer();
    assert_eq!(guest.event(), [0; 4]);
    guest.expect_nothing();
    guest.add_event_buffer();
    guest.accept();
    assert_eq!(program.line(), "connected\n");
}

#[test]
fn a_restored_guest_connects_only_after_the_reset_event() {
    let directory = Directory::new();
    let host = UnixListener::bind(directory.path("host")).unwrap();
    let mut guest = Guest::start_as(SessionOrigin::Resumed, &directory);
    // The driver would close this connection without a message if it was established now.
    guest.queue(PORTS, Operation::Request, &[]);
    guest.add_event_buffer();
    assert_eq!(guest.event(), [0; 4]);
    guest.expect_nothing();
    guest.add_event_buffer();
    assert_eq!(guest.expect(Operation::Response).ports_to_guest(), PORTS);
    let mut program = HostProgram::new(host.accept().unwrap().0);
    guest.queue(PORTS, Operation::Data, b"hello\n");
    assert_eq!(program.line(), "hello\n");
}

#[test]
fn a_late_packet_of_a_saved_guest_does_not_end_a_new_connection() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let _program = directory.connect(PORT);
    let old = guest.accept();
    drop(guest);

    let mut guest = Guest::start_as(SessionOrigin::Resumed, &directory);
    let mut program = directory.connect(PORT);
    guest.add_event_buffer();
    assert_eq!(guest.event(), [0; 4]);
    guest.add_event_buffer();
    let new = guest.expect(Operation::Request).ports_to_guest();
    guest.send_data(old, b"late");
    assert_eq!(guest.expect(Operation::Reset).ports_to_guest(), old);
    guest.send(new, Operation::Response);
    assert_eq!(program.line(), "connected\n");
}

#[test]
fn a_restored_guest_receives_the_reset_event_after_a_pause() {
    let directory = Directory::new();
    let mut guest = Guest::start_as(SessionOrigin::Resumed, &directory);
    let _program = directory.connect(PORT);
    guest.expect_nothing();
    let queues = guest.device.stop();
    guest.device.resume(queues);
    guest.add_event_buffer();
    assert_eq!(guest.event(), [0; 4]);
    guest.expect_nothing();
    guest.add_event_buffer();
    guest.accept();
}

#[test]
fn invalid_packets_are_ignored_or_reported() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    // The device answers neither of these packets.
    guest.send(PORTS, Operation::Reset);
    let foreign = Header::from_guest(CID + 1, PORTS, Operation::Request);
    guest.send_raw(foreign.as_bytes(), &[]);
    guest.expect_nothing();
    // A truncated header is a protocol violation.
    guest.queue_raw(&foreign.as_bytes()[..43], &[]);
    guest.device.wait_until_broken();
    assert_eq!(guest.device.stop().len(), 3);
}

#[test]
fn the_activity_after_a_violation_and_a_pause_is_counted() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    guest.queue_raw(&[0; 43], &[]);
    guest.device.wait_until_broken();
    let queues = guest.device.stop();
    guest.device.resume(queues);
    let ports = Ports {
        host: FIRST_EXIT_PORT + 3,
        guest: PORT,
    };
    guest.send(ports, Operation::Request);
    guest.expect(Operation::Reset);
    assert_eq!(guest.reported_exit_code(), Some(3));
}

#[test]
fn a_socket_belongs_to_one_device() {
    let directory = Directory::new();
    let worker = Arc::new(Worker::start("test").unwrap());
    let vsock = Vsock::new(worker, directory.listen().unwrap(), directory.settings()).unwrap();
    assert!(directory.listen().is_err());
    let mut cid = [0; 10];
    vsock.read_configuration(0, &mut cid);
    assert_eq!(cid, [7, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    drop(vsock);
    assert!(!directory.path("guest").exists());
    for number in [0, 1, 2, u32::MAX] {
        assert!(GuestCid::new(number).is_err());
    }
}

#[test]
fn a_passed_socket_is_not_removed() {
    let directory = Directory::new();
    let listener = UnixListener::bind(directory.path("guest")).unwrap();
    let worker = Arc::new(Worker::start("test").unwrap());
    let socket = VsockSocket::from_listener(listener).unwrap();
    drop(Vsock::new(worker, socket, directory.settings()).unwrap());
    assert!(directory.path("guest").exists());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// After arbitrary packets, the device continues to work, and new connections are possible. The
    /// test uses only a few ports, so that packets refer to the same connections.
    #[test]
    fn arbitrary_packets_do_not_affect_other_connections(
        packets in prop::collection::vec(
            (0..2_u32, 0..2_u32, 0..9_u16, any::<u32>(), 0..64_usize, any::<(u32, u32)>()), 1..60),
    ) {
        let directory = Directory::new();
        let _listener = UnixListener::bind(directory.path("host"))?;
        let mut guest = Guest::start(&directory);
        for (host, port, operation, flags, size, (allocated, forwarded)) in packets {
            let ports = Ports { host: MAPPED_PORT + host, guest: port };
            let mut header = Header::from_guest(CID, ports, Operation::Data)
                .with_content(flags, u32::try_from(size)?)
                .with_credit(Credit { allocated, forwarded })
                .as_bytes()
                .to_vec();
            // The operation is after two CIDs, two ports, the size and the type.
            header[30..32].copy_from_slice(&operation.to_le_bytes());
            guest.send_raw(&header, &vec![0; size]);
        }
        let mut program = directory.connect(PORT);
        let ports = loop {
            let packet = guest.packet();
            if packet.operation() == Operation::Request {
                break packet.header.ports_to_guest();
            }
        };
        guest.send(ports, Operation::Response);
        prop_assert_eq!(program.line(), "connected\n");
        prop_assert!(!guest.device.signal.is_broken());
    }
}
