//! Tests that run the worker of the device turn by turn.

use kiln_event_loop::Step;

use super::guest::{EVENT, RECEIVE_QUEUE, TRANSMIT_QUEUE};
use super::*;

/// A guest, and the worker of its device.
struct Turns {
    guest: Guest,
    worker: Arc<Worker>,
}

impl Turns {
    /// Starts the device, and runs the worker until it is idle.
    fn start(directory: &Directory) -> Self {
        let worker = Arc::new(Worker::stepped().unwrap());
        let guest = Guest::start_in(Arc::clone(&worker), SessionOrigin::NewDriver, directory);
        let turns = Self { guest, worker };
        turns.settle();
        turns
    }

    /// Runs the worker until it is idle.
    fn settle(&self) {
        let is_idle = |_| self.worker.step(Duration::ZERO) == Step::Idle;
        assert!((0..1000).any(is_idle), "the device is never idle");
    }

    /// Sends a packet, and runs the worker until it is idle.
    fn send(&mut self, ports: Ports, operation: Operation, data: &[u8]) {
        self.guest.queue(ports, operation, data);
        self.settle();
    }

    /// Returns the number of bytes that the socket of the host program has accepted.
    fn forwarded(&mut self, ports: Ports) -> usize {
        self.send(ports, Operation::CreditRequest, &[]);
        let packets = iter::from_fn(|| self.guest.packet_so_far());
        let last = packets.last().unwrap();
        usize::try_from(last.header.credit().forwarded).unwrap()
    }
}

#[test]
fn a_device_with_a_connection_becomes_idle() {
    let directory = Directory::new();
    let mut turns = Turns::start(&directory);
    let _program = directory.connect(PORT);
    turns.settle();
    let ports = turns.guest.expect(Operation::Request).ports_to_guest();
    turns.send(ports, Operation::Response, &[]);
}

#[test]
fn all_packets_of_one_notification_are_served() {
    /// More packets than the device transfers in one turn.
    const PACKETS: usize = 250;
    /// The number of descriptors that remain besides those of the first buffers.
    const ROOMS: usize = 192;
    let directory = Directory::new();
    let mut turns = Turns::start(&directory);
    let closed = Ports { host: 1, guest: 2 };
    for _ in 0..PACKETS {
        turns.guest.queue(closed, Operation::Request, &[]);
    }
    turns.settle();
    let drivers = &mut turns.guest.device.drivers;
    assert_eq!(drivers[TRANSMIT_QUEUE].take_used().unwrap().len(), PACKETS);
    drop(drivers[RECEIVE_QUEUE].take_used().unwrap());

    // Now only the guest receives packets.
    for _ in 0..ROOMS {
        turns.guest.device.ask(RECEIVE_QUEUE, &[], &[(EVENT, 64)]);
    }
    turns.settle();
    let resets = turns.guest.device.drivers[RECEIVE_QUEUE].take_used();
    assert_eq!(resets.unwrap().len(), ROOMS);
}

#[test]
fn new_data_does_not_overtake_buffered_data() {
    const SIZE: usize = 0x1000;
    let directory = Directory::new();
    let mut turns = Turns::start(&directory);
    let mut program = directory.connect(PORT);
    turns.settle();
    let ports = turns.guest.expect(Operation::Request).ports_to_guest();
    turns.send(ports, Operation::Response, &[]);
    assert_eq!(program.line(), "connected\n");
    let mut sent = 0;
    let forwarded = loop {
        turns.send(ports, Operation::Data, &[1; SIZE]);
        sent += SIZE;
        let forwarded = turns.forwarded(ports);
        if forwarded < sent {
            break forwarded;
        }
    };
    // The device learns about the new data and about the space in the socket at the same time.
    turns.guest.queue(ports, Operation::Data, &[2; SIZE]);
    let mut received = vec![0; forwarded];
    program.0.read_exact(&mut received).unwrap();
    turns.settle();
    let mut rest = vec![0; sent - forwarded + SIZE];
    program.0.read_exact(&mut rest).unwrap();
    let (old, new) = rest.split_at(sent - forwarded);
    assert!(old.iter().all(|byte| *byte == 1));
    assert!(new.iter().all(|byte| *byte == 2));
}
