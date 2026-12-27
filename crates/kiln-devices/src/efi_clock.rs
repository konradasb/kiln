//! The clock of an aarch64 machine with ACPI, which returns the time of the host.
//!
//! Linux has no ACPI driver for a real-time clock on aarch64. It calls the function `GetTime` of the
//! EFI firmware instead. The function of `kiln-efi` copies the time from this device, which presents
//! it in the format of EFI. The clock cannot be set.

use std::time::{SystemTime, UNIX_EPOCH};

use kiln_bus::{BusDevice, BusRange};
use kiln_units::DateTime;

use crate::registers::{self, ByteRegisters};

/// The size of the structure `EFI_TIME`.
const SIZE: u64 = 16;

/// The clock. It has no state.
#[derive(Debug, Default)]
pub struct EfiClock {}

impl EfiClock {
    /// Returns the address range of a clock at this address.
    #[must_use]
    pub const fn at(start: u64) -> BusRange {
        BusRange { start, size: SIZE }
    }
}

/// Returns a time in UTC as the structure `EFI_TIME`. The nanoseconds, the time zone and the
/// daylight saving time are in the second half, and are always zero. A guest that reads the two
/// halves one after the other therefore never combines two different times.
fn encode(time: &DateTime) -> [u8; 16] {
    // A year has at most four digits until the year 10000.
    let [a, b] = u16::try_from(time.year).unwrap_or(u16::MAX).to_le_bytes();
    let DateTime {
        month,
        day,
        hour,
        minute,
        second,
        ..
    } = *time;
    let mut structure = [0; 16];
    structure[..7].copy_from_slice(&[a, b, month, day, hour, minute, second]);
    structure
}

impl BusDevice for EfiClock {
    fn read(&self, offset: u64, data: &mut [u8]) {
        let since_1970 = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let now = DateTime::from_unix_time(since_1970.as_secs());
        registers::read(&Snapshot(encode(&now)), offset, data);
    }

    fn write(&self, _offset: u64, _data: &[u8]) {}
}

/// The registers at the time of an access.
struct Snapshot([u8; 16]);

impl ByteRegisters for Snapshot {
    fn read_register(&self, offset: u64) -> u8 {
        let index = usize::try_from(offset).ok();
        let byte = index.and_then(|index| self.0.get(index));
        byte.copied().unwrap_or(0)
    }

    fn write_register(&self, _offset: u64, _value: u8) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_has_the_format_of_efi() {
        // 2026-12-25 10:20:30 UTC.
        let time = DateTime::from_unix_time(1_798_194_030);
        let expected = [0xea, 0x07, 12, 25, 10, 20, 30];
        let encoded = encode(&time);
        assert_eq!(encoded[..7], expected);
        assert_eq!(encoded[7..], [0; 9]);
    }

    #[test]
    fn an_access_can_have_any_offset_and_width() {
        let clock = EfiClock::default();
        let mut half = [0xff; 8];
        clock.read(0, &mut half);
        assert!(u16::from_le_bytes([half[0], half[1]]) >= 2026, "{half:?}");
        clock.read(12, &mut half);
        assert_eq!(half, [0; 8]);
        clock.read(u64::MAX, &mut half);
        clock.write(0, &[1; 8]);
    }
}
