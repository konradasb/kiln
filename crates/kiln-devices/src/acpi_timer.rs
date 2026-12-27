//! The ACPI power management timer, a counter at a fixed frequency.
//!
//! Firmware measures its delays with this timer, because it runs before the frequency of any other
//! clock is known. An operating system does not find the timer, because the ACPI tables declare that
//! the VM has none of the fixed hardware to which it belongs.

use std::time::Instant;

use kiln_bus::{BusDevice, BusRange};

/// The frequency that the ACPI specification defines, in Hz.
const FREQUENCY: u128 = 3_579_545;

/// The number of nanoseconds in a second.
const NANOSECONDS: u128 = 1_000_000_000;

/// The timer. It has no state: after a restore, it starts again at zero, and only a delay that is
/// just being measured has another length.
#[derive(Debug)]
pub struct AcpiTimer {
    /// The time at which the counter was zero.
    start: Instant,
}

impl AcpiTimer {
    /// The I/O ports of the counter.
    pub const PORTS: BusRange = BusRange {
        start: 0x608,
        size: 4,
    };

    /// Returns a timer that starts now.
    #[must_use]
    pub fn start() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

/// Returns the value of the counter after a number of nanoseconds. The counter has 32 bits, and
/// overflows after 20 minutes.
fn count_after(nanoseconds: u128) -> [u8; 4] {
    let count = nanoseconds.saturating_mul(FREQUENCY) / NANOSECONDS;
    let [first, second, third, fourth, ..] = count.to_le_bytes();
    [first, second, third, fourth]
}

impl BusDevice for AcpiTimer {
    fn read(&self, offset: u64, data: &mut [u8]) {
        let count = count_after(self.start.elapsed().as_nanos());
        let offset = usize::try_from(offset).unwrap_or(count.len());
        for (byte, value) in data.iter_mut().zip(count.iter().skip(offset)) {
            *byte = *value;
        }
    }

    /// Ignores the write, because the counter is read-only.
    fn write(&self, _offset: u64, _data: &[u8]) {}
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_counter_has_the_frequency_of_the_specification() {
        assert_eq!(count_after(0), [0; 4]);
        let second = u32::from_le_bytes(count_after(NANOSECONDS));
        assert_eq!(second, 3_579_545);
        // 2^32 counts, rounded up to the next nanosecond.
        let overflow = ((1_u128 << 32) * NANOSECONDS).div_ceil(FREQUENCY);
        assert_eq!(count_after(overflow), [0; 4]);
        assert_eq!(count_after(overflow - 1), [0xff; 4]);
    }

    #[test]
    fn the_counter_runs_and_ignores_writes() {
        let timer = AcpiTimer::start();
        thread::sleep(Duration::from_millis(2));
        timer.write(0, &[0; 4]);
        let mut count = [0; 4];
        timer.read(0, &mut count);
        // 1 ms has 3,579 counts.
        assert!(u32::from_le_bytes(count) > 3_579);
    }
}
