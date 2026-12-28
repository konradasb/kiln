//! The power button of an aarch64 machine: a line of a `PrimeCell` GPIO controller (PL061).
//!
//! Linux reports a key event for each change of the line. Its driver waits for 5 ms after an
//! interrupt, and then reads the level. The button therefore stays pressed until the guest has read
//! the level, and needs no timer.
//!
//! The controller detects edges only. All other lines are always low.

use std::sync::{Mutex, MutexGuard, PoisonError};

use kiln_bus::{BusDevice, BusRange};
use serde::{Deserialize, Serialize};

use super::{SIZE, WordRegisters, read, write};
use crate::InterruptLine;

/// The offset after the data register. The register occupies 256 addresses, because bits 2 to 9 of
/// the offset select the lines of the access.
const DATA_END: u64 = 0x400;

/// The offset of the direction register. A set bit denotes an output.
const DIRECTION: u64 = 0x400;

/// The offset of the register that selects level detection.
const SENSE: u64 = 0x404;

/// The offset of the register that selects the detection of both edges.
const BOTH_EDGES: u64 = 0x408;

/// The offset of the register that selects rising edges instead of falling ones.
const RISING_EDGE: u64 = 0x40c;

/// The offset of the interrupt enable register.
const ENABLE: u64 = 0x410;

/// The offset of the register with all detected edges.
const DETECTED: u64 = 0x414;

/// The offset of the register with the pending interrupts.
const PENDING: u64 = 0x418;

/// The offset of the register that clears detected edges.
const CLEAR: u64 = 0x41c;

/// The bit of the button in all registers.
const BUTTON: u8 = 1 << PowerButton::LINE;

/// The registers of the controller, and the position of the button.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PowerButtonState {
    /// The direction register, which has no function.
    direction: u8,
    /// The register that selects level detection, which has no function.
    sense: u8,
    /// The lines with a detection of both edges.
    both_edges: u8,
    /// The lines with a detection of rising edges, if they do not detect both.
    rising_edge: u8,
    /// The enabled interrupts.
    enabled: u8,
    /// Whether an edge of the button was detected.
    is_detected: bool,
    /// Whether the button is pressed.
    is_pressed: bool,
}

/// A power button.
#[derive(Debug)]
pub struct PowerButton {
    /// The registers.
    state: Mutex<PowerButtonState>,
    /// The interrupt line of the controller.
    interrupt: Box<dyn InterruptLine>,
}

impl PowerButton {
    /// The line of the button.
    pub const LINE: u32 = 3;

    /// Returns a button with this state. A new button has the default state.
    #[must_use]
    pub fn new(state: PowerButtonState, interrupt: Box<dyn InterruptLine>) -> Self {
        Self {
            state: Mutex::new(state),
            interrupt,
        }
    }

    /// Returns the address range of a controller at this address.
    #[must_use]
    pub const fn at(start: u64) -> BusRange {
        BusRange { start, size: SIZE }
    }

    /// Presses the button. It is released when the guest has noticed it.
    pub fn press(&self) {
        self.change(|state| state.move_to(true));
    }

    /// Returns the state.
    #[must_use]
    pub fn state(&self) -> PowerButtonState {
        *self.lock()
    }

    /// Resets the registers, and releases the button.
    pub fn reset(&self) {
        *self.lock() = PowerButtonState::default();
    }

    /// Changes the state, and raises an interrupt if one is newly pending.
    fn change<T>(&self, change: impl FnOnce(&mut PowerButtonState) -> T) -> T {
        let mut state = self.lock();
        let was_pending = state.pending() != 0;
        let result = change(&mut state);
        let is_pending = state.pending() != 0;
        drop(state);
        if is_pending && !was_pending {
            self.interrupt.raise();
        }
        result
    }

    /// Returns the registers. No thread panics while it holds the lock.
    fn lock(&self) -> MutexGuard<'_, PowerButtonState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl PowerButtonState {
    /// Presses or releases the button. A detected edge remains until the guest clears it.
    fn move_to(&mut self, is_pressed: bool) {
        let is_wanted =
            self.both_edges & BUTTON != 0 || (self.rising_edge & BUTTON != 0) == is_pressed;
        self.is_detected |= is_wanted && self.is_pressed != is_pressed;
        self.is_pressed = is_pressed;
    }

    /// Returns the bit of the button if an edge was detected.
    fn detected(self) -> u8 {
        if self.is_detected { BUTTON } else { 0 }
    }

    /// Returns the pending interrupts.
    fn pending(self) -> u8 {
        self.detected() & self.enabled
    }

    /// Reads the levels of the lines in `mask`. This read releases a pressed button.
    fn read_levels(&mut self, mask: u8) -> u8 {
        if !self.is_pressed || mask & BUTTON == 0 {
            return 0;
        }
        self.move_to(false);
        BUTTON
    }
}

impl WordRegisters for PowerButton {
    const PERIPHERAL_ID: [u8; 4] = [0x61, 0x10, 0x04, 0x00];

    fn read_register(&self, offset: u64) -> u32 {
        let value = match offset {
            0..DATA_END => {
                let [mask, ..] = (offset >> 2).to_le_bytes();
                self.change(|state| state.read_levels(mask))
            }
            DIRECTION => self.lock().direction,
            SENSE => self.lock().sense,
            BOTH_EDGES => self.lock().both_edges,
            RISING_EDGE => self.lock().rising_edge,
            ENABLE => self.lock().enabled,
            DETECTED => self.lock().detected(),
            PENDING => self.lock().pending(),
            _ => 0,
        };
        value.into()
    }

    fn write_register(&self, offset: u64, value: u32) {
        let [value, ..] = value.to_le_bytes();
        self.change(|state| match offset {
            DIRECTION => state.direction = value,
            SENSE => state.sense = value,
            BOTH_EDGES => state.both_edges = value,
            RISING_EDGE => state.rising_edge = value,
            ENABLE => state.enabled = value,
            CLEAR => state.is_detected &= value & BUTTON == 0,
            _ => {}
        });
    }
}

impl BusDevice for PowerButton {
    fn read(&self, offset: u64, data: &mut [u8]) {
        read(self, offset, data);
    }

    fn write(&self, offset: u64, data: &[u8]) {
        write(self, offset, data);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// The offset of the data register for the line of the button.
    const LEVEL: u64 = 1 << (PowerButton::LINE + 2);

    /// Returns a button and the counter of its interrupts. The tests of the serial port implement
    /// the interrupt line for the counter.
    fn button() -> (PowerButton, Arc<AtomicU32>) {
        let count = Arc::new(AtomicU32::new(0));
        let button = PowerButton::new(PowerButtonState::default(), Box::new(Arc::clone(&count)));
        (button, count)
    }

    fn register(button: &PowerButton, offset: u64) -> u8 {
        let mut value = [0xff];
        button.read(offset, &mut value);
        value[0]
    }

    /// Handles an interrupt like the driver of Linux, and returns the level of the line.
    fn handle(button: &PowerButton) -> u8 {
        assert_eq!(register(button, PENDING), BUTTON);
        button.write(CLEAR, &[BUTTON]);
        assert_eq!(register(button, PENDING), 0);
        register(button, LEVEL)
    }

    #[test]
    fn the_guest_sees_a_press_and_a_release() {
        let (button, interrupts) = button();
        button.write(BOTH_EDGES, &[BUTTON]);
        button.write(ENABLE, &[BUTTON]);
        for round in 1..=2 {
            button.press();
            assert_eq!(interrupts.load(Ordering::Relaxed), 2 * round - 1);
            assert_eq!(handle(&button), BUTTON);
            assert_eq!(interrupts.load(Ordering::Relaxed), 2 * round);
            assert_eq!(handle(&button), 0);
        }
    }

    #[test]
    fn a_press_before_the_driver_starts_is_not_lost() {
        let (button, interrupts) = button();
        button.write(BOTH_EDGES, &[BUTTON]);
        button.press();
        assert_eq!(interrupts.load(Ordering::Relaxed), 0);
        assert_eq!(register(&button, DETECTED), BUTTON);
        button.write(ENABLE, &[BUTTON]);
        assert_eq!(interrupts.load(Ordering::Relaxed), 1);
        assert_eq!(handle(&button), BUTTON);
    }

    #[test]
    fn one_edge_can_be_selected() {
        for (rising_edge, on_press, on_release) in [(BUTTON, 1, 1), (0, 0, 1)] {
            let (button, interrupts) = button();
            button.write(RISING_EDGE, &[rising_edge]);
            button.write(ENABLE, &[0xff]);
            button.press();
            assert_eq!(interrupts.load(Ordering::Relaxed), on_press);
            register(&button, LEVEL);
            assert_eq!(interrupts.load(Ordering::Relaxed), on_release);
        }
    }

    #[test]
    fn a_read_of_other_lines_does_not_release_the_button() {
        let (button, _) = button();
        button.press();
        assert_eq!(register(&button, 0x3fc & !LEVEL), 0);
        assert!(button.state().is_pressed);
        assert_eq!(register(&button, 0x3fc), BUTTON);
        assert!(!button.state().is_pressed);
        button.press();
        button.reset();
        assert_eq!(button.state(), PowerButtonState::default());
    }

    #[test]
    fn registers_keep_their_values() {
        let (button, _) = button();
        for offset in [DIRECTION, SENSE, BOTH_EDGES, RISING_EDGE, ENABLE] {
            button.write(offset, &[0x5a, 0xff, 0xff, 0xff]);
            assert_eq!(register(&button, offset), 0x5a);
        }
        assert_eq!(register(&button, 0xfe0), 0x61);
    }

    #[test]
    fn offsets_without_a_register_have_no_effect() {
        let (button, interrupts) = button();
        button.write(ENABLE, &[BUTTON]);
        let state = button.state();
        for offset in [0x401, 0x41d, 0x420, 0xfe0, SIZE, u64::MAX] {
            button.write(offset, &[0xff; 4]);
            assert_eq!(button.state(), state, "{offset:#x}");
        }
        assert_eq!(register(&button, 0x420), 0);
        assert_eq!(register(&button, u64::MAX), 0);
        assert_eq!(interrupts.load(Ordering::Relaxed), 0);
    }
}
