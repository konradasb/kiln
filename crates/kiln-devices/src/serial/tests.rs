//! Tests of the serial port through its registers.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use proptest::prelude::*;

use super::*;
use crate::{OutputBuffer, TakenOutput};

impl InterruptLine for Arc<AtomicU32> {
    fn raise(&self) {
        self.fetch_add(1, Ordering::Relaxed);
    }
}

/// The other end of a port.
#[derive(Debug)]
struct Peer {
    output: OutputBuffer,
    rooms: AtomicU32,
}

impl SerialPeer for Arc<Peer> {
    fn take(&self, byte: u8) {
        self.output.push(byte);
    }

    fn has_room(&self) {
        self.rooms.fetch_add(1, Ordering::Relaxed);
    }
}

/// A serial port with a simulated peer and interrupt line.
struct Fixture {
    serial: Serial,
    peer: Arc<Peer>,
    interrupts: Arc<AtomicU32>,
}

impl Fixture {
    fn new(state: SerialState) -> Self {
        let peer = Arc::new(Peer {
            output: OutputBuffer::new(64),
            rooms: AtomicU32::new(0),
        });
        let interrupts = Arc::new(AtomicU32::new(0));
        let serial = Serial::new(
            state,
            Box::new(Arc::clone(&peer)),
            Box::new(Arc::clone(&interrupts)),
        );
        Self {
            serial,
            peer,
            interrupts,
        }
    }

    fn read(&self, offset: u64) -> u8 {
        self.serial.read_register(offset)
    }

    fn write(&self, offset: u64, value: u8) {
        self.serial.write_register(offset, value);
    }

    /// Returns the output of the guest since the last call.
    fn output(&self) -> TakenOutput {
        self.peer.output.take()
    }

    /// Returns the number of notifications about free room since the last call.
    fn rooms(&self) -> u32 {
        self.peer.rooms.swap(0, Ordering::Relaxed)
    }

    /// Returns the number of interrupts since the last call.
    fn interrupts(&self) -> u32 {
        self.interrupts.swap(0, Ordering::Relaxed)
    }
}

#[test]
fn output_reaches_the_peer() {
    let port = Fixture::new(SerialState::default());
    b"hello"
        .iter()
        .for_each(|byte| port.write(offset::DATA, *byte));
    assert_eq!(port.output().bytes, b"hello");
    assert_eq!(port.read(offset::LINE_STATUS), LineStatus::SENT);
    assert_eq!(port.interrupts(), 0);
}

#[test]
fn the_transmitter_interrupt_is_raised_once() {
    let port = Fixture::new(SerialState::default());
    port.write(offset::INTERRUPT_ENABLE, InterruptEnable::SENT);
    assert_eq!(port.interrupts(), 1);
    assert_eq!(port.read(offset::INTERRUPT_CAUSE), 0b010);
    assert_eq!(port.read(offset::INTERRUPT_CAUSE), 0b001);
    port.write(offset::DATA, b'x');
    assert_eq!(port.interrupts(), 1);
    assert_eq!(port.read(offset::INTERRUPT_CAUSE), 0b010);
}

#[test]
fn received_bytes_wait_until_they_are_read() {
    let port = Fixture::new(SerialState::default());
    port.write(offset::FIFO_CONTROL, FifoControl::ENABLE);
    port.write(offset::INTERRUPT_ENABLE, InterruptEnable::RECEIVED);
    let input: Vec<u8> = (0..20).collect();
    assert_eq!(port.serial.receive(&input), 16);
    assert_eq!(port.interrupts(), 1);
    assert_eq!(port.serial.receive(&input), 0);
    assert_eq!(port.interrupts(), 0);
    assert_eq!(port.read(offset::INTERRUPT_CAUSE), 0b1100_0100);
    for expected in 0..16 {
        assert_eq!(port.rooms(), 0);
        assert_eq!(port.read(offset::LINE_STATUS) & 1, 1);
        assert_eq!(port.read(offset::DATA), expected);
    }
    assert_eq!(port.read(offset::LINE_STATUS) & 1, 0);
    assert_eq!(port.read(offset::INTERRUPT_CAUSE), 0b1100_0001);
    assert_eq!(port.rooms(), 1);

    port.serial.receive(&input);
    port.write(offset::FIFO_CONTROL, FifoControl::ENABLE);
    assert_eq!(port.read(offset::LINE_STATUS) & 1, 1);
    port.write(offset::FIFO_CONTROL, FifoControl::CLEAR_RECEIVED);
    assert_eq!(port.rooms(), 1);
    assert_eq!(port.read(offset::LINE_STATUS) & 1, 0);
}

#[test]
fn input_that_arrives_while_interrupts_are_disabled_raises_one_when_they_are_enabled() {
    // The Linux console disables the interrupts for each message that it prints.
    let port = Fixture::new(SerialState::default());
    port.write(offset::INTERRUPT_ENABLE, InterruptEnable::RECEIVED);
    port.write(offset::INTERRUPT_ENABLE, 0);
    assert_eq!(port.serial.receive(b"x"), 1);
    assert_eq!(port.interrupts(), 0);
    port.write(offset::INTERRUPT_ENABLE, InterruptEnable::RECEIVED);
    assert_eq!(port.interrupts(), 1);
    assert_eq!(port.read(offset::INTERRUPT_CAUSE), 0b0100);
}

#[test]
fn receive_interrupts_have_priority() {
    let port = Fixture::new(SerialState::default());
    port.write(offset::FIFO_CONTROL, FifoControl::ENABLE);
    let both = InterruptEnable::RECEIVED | InterruptEnable::SENT;
    port.write(offset::INTERRUPT_ENABLE, both);
    assert_eq!(port.serial.receive(b"xy"), 2);
    // The interrupt remains pending as long as there is input, regardless of the number of reads.
    for expected in *b"xy" {
        assert_eq!(port.read(offset::INTERRUPT_CAUSE), 0b1100_0100);
        assert_eq!(port.read(offset::DATA), expected);
    }
    // The other interrupt is still pending.
    assert_eq!(port.read(offset::INTERRUPT_CAUSE), 0b1100_0010);
    assert_eq!(port.read(offset::INTERRUPT_CAUSE), 0b1100_0001);
}

#[test]
fn the_divisor_latch_replaces_the_first_two_registers() {
    let port = Fixture::new(SerialState::default());
    port.write(offset::LINE_CONTROL, LineControl::DIVISOR_ACCESS | 0b11);
    // A guest can write both bytes in one access.
    BusDevice::write(&port.serial, offset::DATA, &[0x0c, 0x01]);
    assert_eq!([port.read(0), port.read(1)], [0x0c, 0x01]);
    port.write(offset::LINE_CONTROL, 0b11);
    assert_eq!([port.read(0), port.read(1)], [0, 0]);
    assert_eq!(port.output(), TakenOutput::default());
}

#[test]
fn loopback_mode_returns_the_output() {
    let port = Fixture::new(SerialState::default());
    assert_eq!(port.read(offset::MODEM_STATUS), 0xb0);
    // Linux detects a port in this way.
    port.write(offset::MODEM_CONTROL, 0x1a);
    assert_eq!(port.read(offset::MODEM_STATUS), 0x90);
    port.write(offset::MODEM_CONTROL, 0x15);
    assert_eq!(port.read(offset::MODEM_STATUS), 0x60);
    port.write(offset::DATA, 0x42);
    assert_eq!(port.read(offset::DATA), 0x42);
    assert_eq!(port.output(), TakenOutput::default());
}

#[test]
fn a_reset_restores_the_default_state() {
    let port = Fixture::new(SerialState::default());
    port.write(offset::LINE_CONTROL, 0x83);
    port.write(offset::DATA, 0x42);
    assert_eq!(port.serial.receive(b"typed for it"), 12);
    let _ = port.rooms();
    port.serial.reset();
    assert_eq!(port.serial.state(), SerialState::default());
    // The sender waits for this notification if the FIFO was full.
    assert_eq!(port.rooms(), 1);
}

proptest! {
    /// Performs arbitrary actions. A copy created from the saved state must then behave like the
    /// original.
    #[test]
    fn a_restored_port_behaves_like_the_original(
        before in prop::collection::vec((0_u64..10, any::<u8>(), 0..3), 0..60),
        after in prop::collection::vec((0_u64..10, any::<u8>(), 0..3), 0..60),
    ) {
        let act = |port: &Fixture, (offset, value, action): (u64, u8, i32)| match action {
            0 => port.read(offset),
            1 => {
                port.write(offset, value);
                0
            }
            _ => u8::from(port.serial.receive(&[value]) > 0),
        };
        let original = Fixture::new(SerialState::default());
        for action in before {
            act(&original, action);
        }
        let _ = (original.output(), original.interrupts());
        let copy = Fixture::new(original.serial.state());
        for action in after {
            prop_assert_eq!(act(&original, action), act(&copy, action));
        }
        prop_assert_eq!(original.output(), copy.output());
        prop_assert_eq!(original.interrupts(), copy.interrupts());
        prop_assert!(original.serial.state().received.len() <= FIFO_SIZE);
    }
}
