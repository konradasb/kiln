//! The `PrimeCell` real-time clock (PL031), which returns the time of the host.
//!
//! Linux reads the clock once during the boot, and keeps the time itself afterwards. The clock
//! cannot be set, and has no alarm and no interrupts.

use std::time::{SystemTime, UNIX_EPOCH};

use kiln_bus::{BusDevice, BusRange};

use super::{SIZE, WordRegisters, read, write};

/// The offset of the data register, which contains the seconds since 1970.
const DATA: u64 = 0x00;

/// The offset of the control register.
const CONTROL: u64 = 0x0c;

/// The value of the control register: the clock is running.
const RUNNING: u32 = 1;

/// The real-time clock. It has no state.
#[derive(Debug, Default)]
pub struct PrimeCellClock {}

impl PrimeCellClock {
    /// Returns the address range of a clock at this address.
    #[must_use]
    pub const fn at(start: u64) -> BusRange {
        BusRange { start, size: SIZE }
    }
}

/// Returns the time of the host. The register has 32 bits, which are sufficient until 2106.
fn now() -> u32 {
    let since_1970 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    u32::try_from(since_1970.as_secs()).unwrap_or(u32::MAX)
}

impl WordRegisters for PrimeCellClock {
    const PERIPHERAL_ID: [u8; 4] = [0x31, 0x10, 0x04, 0x00];

    fn read_register(&self, offset: u64) -> u32 {
        match offset {
            DATA => now(),
            CONTROL => RUNNING,
            _ => 0,
        }
    }

    fn write_register(&self, _offset: u64, _value: u32) {}
}

impl BusDevice for PrimeCellClock {
    fn read(&self, offset: u64, data: &mut [u8]) {
        read(self, offset, data);
    }

    fn write(&self, offset: u64, data: &[u8]) {
        write(self, offset, data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn register(offset: u64) -> u32 {
        let mut value = [0; 4];
        PrimeCellClock::default().read(offset, &mut value);
        u32::from_le_bytes(value)
    }

    #[test]
    fn the_clock_returns_the_time_of_the_host() {
        let before = now();
        let read = register(DATA);
        assert!((before..=now()).contains(&read), "{read}");
        assert_eq!(register(CONTROL), 1);
    }

    #[test]
    fn the_last_registers_identify_the_model() {
        let combined = |first: u64| {
            let bytes = (0..4).map(|index| register(first + 4 * index) << (8 * index));
            bytes.sum::<u32>()
        };
        // Linux compares the lower 20 bits of the first number.
        assert_eq!(combined(0xfe0), 0x0004_1031);
        assert_eq!(combined(0xff0), 0xb105_f00d);
    }

    #[test]
    fn the_other_registers_are_zero() {
        // The alarm, the interrupts, and offsets without a register.
        for offset in [0x04, 0x08, 0x10, 0x18, 0x02, 0x400, 0x1000, u64::MAX] {
            assert_eq!(register(offset), 0, "{offset:#x}");
        }
    }

    #[test]
    fn an_access_can_have_any_width() {
        let clock = PrimeCellClock::default();
        let mut wide = [0xff; 8];
        clock.read(0xfe0, &mut wide);
        assert_eq!(wide, [0x31, 0, 0, 0, 0, 0, 0, 0]);
        let mut narrow = [0xff];
        clock.read(0xfe0, &mut narrow);
        assert_eq!(narrow, [0x31]);
        clock.write(0, &[0xff; 8]);
    }
}
