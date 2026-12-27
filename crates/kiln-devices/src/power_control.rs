//! The ACPI registers for power-off.
//!
//! ACPI defines two registers for hardware-reduced machines: one accepts the sleep state to enter,
//! and one reports a wakeup. Kiln supports only the state S5 (soft off), so no machine wakes up.

use std::fmt::Debug;

use kiln_bus::{BusDevice, BusRange};

use crate::registers::{self, ByteRegisters};

/// The receiver of a power-off request. A vCPU thread calls it, so it must not wait for a vCPU.
pub trait PowerSwitch: Debug + Send + Sync {
    /// The guest has powered off.
    fn turn_off(&self);
}

/// The sleep control and sleep status registers.
#[derive(Debug)]
pub struct PowerControl {
    /// The receiver of power-off requests.
    switch: Box<dyn PowerSwitch>,
}

impl PowerControl {
    /// The I/O ports of both registers.
    pub const PORTS: BusRange = BusRange {
        start: 0x600,
        size: 2,
    };

    /// The offset of the sleep control register.
    pub const CONTROL: u64 = 0;

    /// The offset of the sleep status register.
    pub const STATUS: u64 = 1;

    /// The sleep type of S5, soft off.
    pub const OFF: u8 = 5;

    /// Returns registers that power off the machine through `switch`.
    #[must_use]
    pub fn new(switch: Box<dyn PowerSwitch>) -> Self {
        Self { switch }
    }
}

impl ByteRegisters for PowerControl {
    /// Returns zero: the machine did not wake up.
    fn read_register(&self, _offset: u64) -> u8 {
        0
    }

    fn write_register(&self, offset: u64, value: u8) {
        /// The bit that enters the sleep state.
        const ENTER: u8 = 1 << 5;
        /// The position of the sleep type.
        const STATE_SHIFT: u8 = 2;
        /// The mask of the sleep type.
        const LAST_STATE: u8 = 7;
        let state = (value >> STATE_SHIFT) & LAST_STATE;
        if offset == Self::CONTROL && value & ENTER != 0 && state == Self::OFF {
            self.switch.turn_off();
        }
    }
}

impl BusDevice for PowerControl {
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

    impl PowerSwitch for Arc<AtomicU32> {
        fn turn_off(&self) {
            self.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn only_the_soft_off_state_powers_off() {
        let count = Arc::new(AtomicU32::new(0));
        let power = PowerControl::new(Box::new(Arc::clone(&count)));
        for value in 0..=u8::MAX {
            power.write(PowerControl::STATUS, &[value]);
        }
        assert_eq!(count.load(Ordering::Relaxed), 0);
        let turning_off: Vec<_> = (0..=u8::MAX)
            .filter(|value| {
                power.write(PowerControl::CONTROL, &[*value]);
                count.swap(0, Ordering::Relaxed) == 1
            })
            .collect();
        // Bits 0, 1, 6 and 7 are reserved.
        assert_eq!(turning_off.len(), 16);
        assert!(turning_off.iter().all(|value| value & 0x3c == 0x34));
        let mut registers = [0xff; 2];
        power.read(0, &mut registers);
        assert_eq!(registers, [0; 2]);
    }
}
