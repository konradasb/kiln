//! Tests of pauses, of restored guests, and of the end of a driver.

use super::*;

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
        // The new task also learns of later data.
        guest.expect_nothing();
        program.send(b"later");
        assert_eq!(guest.packet().data, b"later");
    }
}

#[test]
fn connections_survive_starts_without_resources() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let mut programs = [(); 2].map(|()| directory.connect(PORT));
    let ports = [(); 2].map(|()| guest.accept());
    for program in &mut programs {
        assert_eq!(program.line(), "connected\n");
    }
    let queues = guest.device.stop();
    // The sources of the three queues, the arrivals, the listener and the connections.
    assert_eq!(guest.device.resume_after_shortages(&queues), 7);
    for ports in ports {
        guest.send_data(ports, b"still here\n");
    }
    for program in &mut programs {
        assert_eq!(program.line(), "still here\n");
    }
}

/// A task accepts at most 64 programs in one turn.
#[test]
fn many_programs_can_connect_during_a_pause() {
    let directory = Directory::new();
    let mut guest = Guest::start(&directory);
    let queues = guest.device.stop();
    let mut programs: Vec<_> = (0..100).map(|_| directory.connect(PORT)).collect();
    guest.device.resume(queues);
    for program in &mut programs {
        guest.accept();
        assert_eq!(program.line(), "connected\n");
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
