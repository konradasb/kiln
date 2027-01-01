//! The real-time clock of a PC, which returns the time of the host.
//!
//! Linux on KVM reads the time from kvmclock instead, but other guests and boot loaders use the
//! RTC. The clock cannot be set, and has no alarm and no interrupts.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kiln_bus::{BusDevice, BusRange};
use kiln_units::DateTime;
use serde::{Deserialize, Serialize};

use crate::registers::{self, ByteRegisters};

/// The bits of the index register. The highest bit once masked non-maskable interrupts.
const INDEX_MASK: u8 = 0x7f;

/// The index of status register A. Its highest bit announces an update of the time, and is never
/// set here.
const STATUS_A: u8 = 0x0a;

/// The index of status register B.
const STATUS_B: u8 = 0x0b;

/// The value of status register B: 24-hour format and BCD numbers, which every guest supports.
const TWENTY_FOUR_HOURS: u8 = 1 << 1;

/// The index of status register D.
const STATUS_D: u8 = 0x0d;

/// The value of status register D: the battery is good.
const BATTERY_GOOD: u8 = 1 << 7;

/// The time for which a guest reads the same time. It reads the fields one by one, and they must be
/// consistent.
const HOLD: Duration = Duration::from_millis(500);

/// The real-time clock.
#[derive(Debug, Default)]
pub struct Clock {
    /// The state that the guest changes.
    state: Mutex<State>,
}

/// The state of the clock in a snapshot. The guest can be between the write of the index and the
/// read of the register, or between the reads of two fields of the time.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClockState {
    /// The index of the next register to read.
    index: u8,
    /// The time that the guest is reading, in seconds since 1970-01-01.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    held_unix_seconds: Option<u64>,
}

/// The state that the guest changes.
#[derive(Debug, Default)]
struct State {
    /// The index of the next register to read.
    index: u8,
    /// The time that the guest reads.
    held: Option<HeldTime>,
}

/// A time that stays constant for a moment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct HeldTime {
    /// The time in seconds since 1970-01-01.
    unix_seconds: u64,
    /// The start of its validity. In a restored clock, this is the first read.
    since: Option<Instant>,
}

impl HeldTime {
    /// Returns whether the guest still reads this time.
    fn is_valid(&self) -> bool {
        self.since.is_none_or(|since| since.elapsed() < HOLD)
    }
}

impl Clock {
    /// The I/O ports: the index register and the data register.
    pub const PORTS: BusRange = BusRange {
        start: 0x70,
        size: 2,
    };

    /// Creates a clock with the state from a snapshot, or with the default state.
    #[must_use]
    pub fn new(state: ClockState) -> Self {
        let held = state.held_unix_seconds.map(|unix_seconds| HeldTime {
            unix_seconds,
            since: None,
        });
        let state = State {
            // The snapshot is untrusted.
            index: state.index & INDEX_MASK,
            held,
        };
        Self {
            state: Mutex::new(state),
        }
    }

    /// Returns the state for a snapshot.
    #[must_use]
    pub fn state(&self) -> ClockState {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let held = state.held.filter(HeldTime::is_valid);
        ClockState {
            index: state.index,
            held_unix_seconds: held.map(|held| held.unix_seconds),
        }
    }

    /// Resets the clock for a new guest. The time continues.
    pub fn reset(&self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = State::default();
    }
}

impl State {
    /// Returns the time, which stays constant for a moment. A guest reads status register A before
    /// the time, and this read ends the validity.
    fn time(&mut self) -> DateTime {
        let held = self.held.filter(HeldTime::is_valid);
        let unix_seconds = held.map_or_else(now, |held| held.unix_seconds);
        let since = held.and_then(|held| held.since);
        self.held = Some(HeldTime {
            unix_seconds,
            since: since.or_else(|| Some(Instant::now())),
        });
        DateTime::from_unix_time(unix_seconds)
    }

    /// Reads the register at the current index.
    fn read(&mut self) -> u8 {
        match self.index {
            0x00 => decimal(self.time().second),
            0x02 => decimal(self.time().minute),
            0x04 => decimal(self.time().hour),
            0x06 => decimal(self.time().weekday),
            0x07 => decimal(self.time().day),
            0x08 => decimal(self.time().month),
            0x09 => decimal(self.time().year_of_century()),
            0x32 => decimal(self.time().century()),
            STATUS_A => {
                self.held = None;
                // The standard time base of a PC, without periodic interrupts.
                0x20
            }
            STATUS_B => TWENTY_FOUR_HOURS,
            STATUS_D => BATTERY_GOOD,
            _ => 0,
        }
    }
}

/// Returns the time of the host in seconds since 1970-01-01.
fn now() -> u64 {
    let since_1970 = SystemTime::now().duration_since(UNIX_EPOCH);
    since_1970.unwrap_or_default().as_secs()
}

/// Returns a number below 100 in BCD.
fn decimal(number: u8) -> u8 {
    ((number / 10 % 10) << 4) | (number % 10)
}

impl ByteRegisters for Clock {
    fn read_register(&self, offset: u64) -> u8 {
        if offset != 1 {
            // The index register is write-only.
            return 0xff;
        }
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.read()
    }

    fn write_register(&self, offset: u64, value: u8) {
        if offset == 0 {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.index = value & INDEX_MASK;
        }
    }
}

impl BusDevice for Clock {
    fn read(&self, offset: u64, data: &mut [u8]) {
        registers::read(self, offset, data);
    }

    fn write(&self, offset: u64, data: &[u8]) {
        registers::write(self, offset, data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn register(clock: &Clock, index: u8) -> u8 {
        clock.write(0, &[index]);
        let mut value = [0];
        clock.read(1, &mut value);
        value[0]
    }

    #[test]
    fn the_clock_returns_the_time_of_the_host() {
        let clock = Clock::default();
        register(&clock, STATUS_A);
        let before = now();
        let read = [0, 2, 4, 6, 7, 8, 9, 0x32].map(|index| register(&clock, index));
        let after = now();
        let registers = |time| {
            let time = DateTime::from_unix_time(time);
            [
                time.second,
                time.minute,
                time.hour,
                time.weekday,
                time.day,
                time.month,
                time.year_of_century(),
                time.century(),
            ]
            .map(decimal)
        };
        assert!(
            [registers(before), registers(after)].contains(&read),
            "{read:x?}"
        );
    }

    #[test]
    fn a_read_of_status_register_a_ends_the_validity_of_the_time() {
        let clock = Clock::default();
        clock.state.lock().unwrap().held = Some(HeldTime {
            unix_seconds: 0,
            since: Some(Instant::now()),
        });
        assert_eq!(register(&clock, 0x09), 0x70);
        register(&clock, 0x0a);
        assert_eq!(clock.state.lock().unwrap().held, None);
    }

    #[test]
    fn a_snapshot_contains_the_index_and_the_time_that_the_guest_is_reading() {
        // 2001-09-09 01:46:40.
        let clock = Clock::new(ClockState {
            index: 2,
            held_unix_seconds: Some(1_000_000_000),
        });
        // The guest wrote the index before the snapshot, and only reads the register after it.
        let clock = Clock::new(clock.state());
        let mut value = [0];
        clock.read(1, &mut value);
        assert_eq!(value, [0x46]);
        // The other fields belong to the same time, also after a second snapshot.
        assert_eq!(register(&clock, 0), 0x40);
        let clock = Clock::new(clock.state());
        assert_eq!(
            [4, 9, 0x32].map(|index| register(&clock, index)),
            [1, 1, 0x20]
        );
        // The next time that the guest reads is that of the host.
        register(&clock, STATUS_A);
        assert_eq!(clock.state().held_unix_seconds, None);
        let before = now();
        register(&clock, 0);
        assert!(clock.state().held_unix_seconds.unwrap() >= before);
    }

    #[test]
    fn a_restored_time_is_valid_from_its_first_read() {
        let clock = Clock::new(ClockState {
            index: 0,
            held_unix_seconds: Some(0),
        });
        assert_eq!(register(&clock, 0x09), 0x70);
        let held = clock.state.lock().unwrap().held.unwrap();
        assert!(held.since.is_some());
        // An expired time is neither read nor saved.
        let since = Instant::now().checked_sub(HOLD).unwrap();
        clock.state.lock().unwrap().held = Some(HeldTime {
            since: Some(since),
            ..held
        });
        assert_eq!(clock.state().held_unix_seconds, None);
        register(&clock, 0);
        assert_ne!(clock.state().held_unix_seconds, Some(0));
    }

    #[test]
    fn any_state_from_a_snapshot_can_be_read() {
        let clock = Clock::new(ClockState {
            index: 0xff,
            held_unix_seconds: Some(u64::MAX),
        });
        assert_eq!(clock.state().index, INDEX_MASK);
        for index in 0..=u8::MAX {
            register(&clock, index);
        }
        clock.reset();
        assert_eq!(clock.state(), ClockState::default());
    }

    #[test]
    fn numbers_are_converted_to_bcd() {
        assert_eq!([0, 9, 10, 59, 99].map(decimal), [0, 9, 0x10, 0x59, 0x99]);
    }

    #[test]
    fn the_status_says_that_the_time_is_valid() {
        let clock = Clock::default();
        assert_eq!(register(&clock, 0x0a) & 0x80, 0);
        assert_eq!(register(&clock, 0x0b), 0x02);
        // The highest bit of the index is ignored.
        assert_eq!(register(&clock, 0x0d | 0x80), 0x80);
    }
}
