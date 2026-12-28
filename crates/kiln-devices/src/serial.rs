//! A 16550A serial port, which every PC operating system supports.
//!
//! Output leaves the port immediately, so the transmitter is always empty. Input is stored in a
//! FIFO with the size of the real one, and the host is told how many bytes fit.

mod registers;

use std::collections::VecDeque;
use std::fmt::Debug;
use std::sync::{Mutex, MutexGuard, PoisonError};

use kiln_bus::{BusDevice, BusRange};
use serde::{Deserialize, Serialize};

use crate::registers::{ByteRegisters, read, write};
use registers::{
    Cause, FifoControl, InterruptEnable, LineControl, LineStatus, ModemControl, ModemStatus, offset,
};

/// An interrupt line.
pub trait InterruptLine: Debug + Send + Sync {
    /// Raises an edge-triggered interrupt.
    fn raise(&self);
}

/// The other end of a serial port. A vCPU thread calls it, so it must not block. It must not call
/// the port either.
pub trait SerialPeer: Debug + Send + Sync {
    /// Receives a byte from the guest.
    fn take(&self, byte: u8);

    /// The guest has read all input, so the FIFO has room again.
    fn has_room(&self);
}

/// The size of the receive FIFO, as in the real chip.
const FIFO_SIZE: usize = 16;

/// The registers of a serial port.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SerialState {
    /// The interrupt enable register.
    interrupt_enable: u8,
    /// Whether the guest has enabled the FIFOs.
    fifo_enabled: bool,
    /// The line control register, which also selects the divisor latch.
    line_control: u8,
    /// The modem control register.
    modem_control: u8,
    /// The scratch register, which has no function.
    scratch: u8,
    /// The divisor latch. It has no effect.
    divisor: [u8; 2],
    /// Whether the interrupt for an empty transmitter is pending.
    sent_is_news: bool,
    /// The unread input.
    received: VecDeque<u8>,
}

/// A serial port.
#[derive(Debug)]
pub struct Serial {
    /// The registers.
    state: Mutex<SerialState>,
    /// The other end of the port.
    peer: Box<dyn SerialPeer>,
    /// The interrupt line.
    interrupt: Box<dyn InterruptLine>,
}

impl Serial {
    /// The I/O ports of COM1.
    pub const PORTS: BusRange = BusRange {
        start: 0x3f8,
        size: 8,
    };

    /// The interrupt of COM1.
    pub const INTERRUPT: u32 = 4;

    /// Returns a port with this state. A new port has the default state.
    #[must_use]
    pub fn new(
        mut state: SerialState,
        peer: Box<dyn SerialPeer>,
        interrupt: Box<dyn InterruptLine>,
    ) -> Self {
        // A saved state is untrusted.
        state.received.truncate(FIFO_SIZE);
        Self {
            state: Mutex::new(state),
            peer,
            interrupt,
        }
    }

    /// Returns the state of the registers.
    #[must_use]
    pub fn state(&self) -> SerialState {
        self.lock().clone()
    }

    /// Resets the registers to the default state.
    pub fn reset(&self) {
        let mut state = self.lock();
        let was_waiting = !state.received.is_empty();
        *state = SerialState::default();
        if was_waiting {
            self.peer.has_room();
        }
    }

    /// Raises an interrupt if one is pending. The guest may have missed it during a snapshot and
    /// restore.
    pub fn interrupt_again(&self) {
        self.raise_pending(self.lock());
    }

    /// Adds input for the guest. Returns the number of bytes that fit. The caller must send the
    /// others again after [`SerialPeer::has_room`].
    pub fn receive(&self, bytes: &[u8]) -> usize {
        let mut state = self.lock();
        let room = FIFO_SIZE.saturating_sub(state.received.len());
        let count = room.min(bytes.len());
        state.received.extend(bytes.iter().take(count));
        if count > 0 {
            self.raise_pending(state);
        }
        count
    }

    /// Returns the registers. No thread panics while it holds the lock.
    fn lock(&self) -> MutexGuard<'_, SerialState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Raises an interrupt if one is pending, after the release of the lock.
    fn raise_pending(&self, state: MutexGuard<'_, SerialState>) {
        let is_pending = state.cause() != Cause::None;
        drop(state);
        if is_pending {
            self.interrupt.raise();
        }
    }

    /// Reads a received byte, or zero if there is none.
    fn read_received(&self, mut state: MutexGuard<'_, SerialState>) -> u8 {
        let byte = state.received.pop_front();
        if byte.is_some() && state.received.is_empty() {
            self.peer.has_room();
        }
        byte.unwrap_or(0)
    }

    /// Writes the FIFO control register: enables or disables the FIFOs, and clears the receive
    /// FIFO.
    fn control_fifo(&self, mut state: MutexGuard<'_, SerialState>, value: u8) {
        state.fifo_enabled = value & FifoControl::ENABLE != 0;
        if value & FifoControl::CLEAR_RECEIVED != 0 && !state.received.is_empty() {
            state.received.clear();
            self.peer.has_room();
        }
    }

    /// Transmits a byte, or receives it in loopback mode.
    fn send(&self, mut state: MutexGuard<'_, SerialState>, byte: u8) {
        if state.modem_control & ModemControl::LOOPBACK != 0 {
            if state.received.len() < FIFO_SIZE {
                state.received.push_back(byte);
            }
        } else {
            // The lock is still held, which preserves the order of the bytes.
            self.peer.take(byte);
        }
        state.sent_is_news = true;
        self.raise_pending(state);
    }
}

impl SerialState {
    /// Returns whether the first two offsets are the divisor latch.
    fn has_divisor_access(&self) -> bool {
        self.line_control & LineControl::DIVISOR_ACCESS != 0
    }

    /// Returns the pending interrupt with the highest priority.
    fn cause(&self) -> Cause {
        let wants = |interrupt| self.interrupt_enable & interrupt != 0;
        if wants(InterruptEnable::RECEIVED) && !self.received.is_empty() {
            Cause::Received
        } else if wants(InterruptEnable::SENT) && self.sent_is_news {
            Cause::Sent
        } else {
            Cause::None
        }
    }

    /// Reads the interrupt identification register. This read clears the interrupt for an empty
    /// transmitter.
    fn identify_interrupt(&mut self) -> u8 {
        let cause = self.cause();
        if cause == Cause::Sent {
            self.sent_is_news = false;
        }
        cause.number()
            | if self.fifo_enabled {
                Cause::FIFO_ENABLED
            } else {
                0
            }
    }

    /// Returns the modem status register. The other end is always connected and ready, except in
    /// loopback mode.
    fn modem_status(&self) -> u8 {
        if self.modem_control & ModemControl::LOOPBACK == 0 {
            return ModemStatus::CONNECTED;
        }
        let looped = [
            (ModemControl::TERMINAL_READY, ModemStatus::DATA_SET_READY),
            (ModemControl::REQUEST_TO_SEND, ModemStatus::CLEAR_TO_SEND),
            (ModemControl::OUTPUT_1, ModemStatus::RING),
            (ModemControl::OUTPUT_2, ModemStatus::CARRIER),
        ];
        looped
            .into_iter()
            .filter(|(control, _)| self.modem_control & control != 0)
            .fold(0, |status, (_, line)| status | line)
    }
}

impl ByteRegisters for Serial {
    fn read_register(&self, offset: u64) -> u8 {
        let mut state = self.lock();
        match offset {
            offset::DATA if state.has_divisor_access() => state.divisor[0],
            offset::DATA => self.read_received(state),
            offset::INTERRUPT_ENABLE if state.has_divisor_access() => state.divisor[1],
            offset::INTERRUPT_ENABLE => state.interrupt_enable,
            offset::INTERRUPT_CAUSE => state.identify_interrupt(),
            offset::LINE_CONTROL => state.line_control,
            offset::MODEM_CONTROL => state.modem_control,
            offset::LINE_STATUS if state.received.is_empty() => LineStatus::SENT,
            offset::LINE_STATUS => LineStatus::SENT | LineStatus::RECEIVED,
            offset::MODEM_STATUS => state.modem_status(),
            offset::SCRATCH => state.scratch,
            _ => 0xff,
        }
    }

    fn write_register(&self, offset: u64, value: u8) {
        let mut state = self.lock();
        match offset {
            offset::DATA if state.has_divisor_access() => state.divisor[0] = value,
            offset::DATA => self.send(state, value),
            offset::INTERRUPT_ENABLE if state.has_divisor_access() => state.divisor[1] = value,
            offset::INTERRUPT_ENABLE => {
                let added = value & !state.interrupt_enable;
                state.interrupt_enable = value & InterruptEnable::ALL;
                // The transmitter is always empty, so enabling its interrupt raises one.
                state.sent_is_news |= added & InterruptEnable::SENT != 0;
                if added != 0 {
                    self.raise_pending(state);
                }
            }
            offset::FIFO_CONTROL => self.control_fifo(state, value),
            offset::LINE_CONTROL => state.line_control = value,
            offset::MODEM_CONTROL => state.modem_control = value & ModemControl::ALL,
            offset::SCRATCH => state.scratch = value,
            // The status registers are read-only.
            _ => {}
        }
    }
}

impl BusDevice for Serial {
    fn read(&self, offset: u64, data: &mut [u8]) {
        read(self, offset, data);
    }

    fn write(&self, offset: u64, data: &[u8]) {
        write(self, offset, data);
    }
}

#[cfg(test)]
mod tests;
