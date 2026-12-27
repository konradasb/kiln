//! The part of an i8042 keyboard controller that resets the machine.
//!
//! There is no keyboard. The ACPI tables say so, and kernels use the controller only for a reset.

use std::fmt::Debug;

use kiln_bus::{BusDevice, BusRange};

use crate::registers::{self, ByteRegisters};

/// The receiver of a reset request. A vCPU thread calls it, so it must not wait for a vCPU.
pub trait ResetLine: Debug + Send + Sync {
    /// The guest has requested a reset.
    fn reset(&self);
}

/// The keyboard controller of a PC.
#[derive(Debug)]
pub struct KeyboardController {
    /// The receiver of reset requests.
    reset_line: Box<dyn ResetLine>,
}

impl KeyboardController {
    /// The I/O port of the command and status registers. The data port 0x60 is omitted, because
    /// there are no keys.
    pub const PORTS: BusRange = BusRange {
        start: 0x64,
        size: 1,
    };

    /// The command that pulses the reset line of the processor.
    pub const RESET: u8 = 0xfe;

    /// Returns a controller that resets the machine through `reset_line`.
    #[must_use]
    pub fn new(reset_line: Box<dyn ResetLine>) -> Self {
        Self { reset_line }
    }
}

impl ByteRegisters for KeyboardController {
    /// Returns zero: the output buffer is empty, and the controller accepts a command.
    fn read_register(&self, _offset: u64) -> u8 {
        0
    }

    fn write_register(&self, _offset: u64, value: u8) {
        if value == Self::RESET {
            self.reset_line.reset();
        }
    }
}

impl BusDevice for KeyboardController {
    fn read(&self, offset: u64, data: &mut [u8]) {
        registers::read(self, offset, data);
    }

    fn write(&self, offset: u64, data: &[u8]) {
        registers::write(self, offset, data);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    impl ResetLine for Arc<AtomicU32> {
        fn reset(&self) {
            self.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn only_the_reset_command_resets() {
        let resets = Arc::new(AtomicU32::new(0));
        let controller = KeyboardController::new(Box::new(Arc::clone(&resets)));
        for value in 0..=u8::MAX {
            controller.write(0, &[value]);
        }
        assert_eq!(resets.load(Ordering::Relaxed), 1);
        let mut status = [0xff];
        controller.read(0, &mut status);
        assert_eq!(status, [0]);
    }
}
