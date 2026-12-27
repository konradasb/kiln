//! The power button of the guest, which `kiln stop` presses.
//!
//! Linux reports the button as a key of an input device. Usually, `systemd-logind` or `acpid` reads
//! it. A guest from a container image has neither, so the supervisor does.

use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;

use rustix::fs::OFlags;

/// The directory of the input devices.
const DEVICES: &str = "/dev/input";

/// The size of an event: a time of 16 bytes, a type and a code of 2 bytes each, and a value of 4
/// bytes. This is `struct input_event` on 64-bit architectures.
const EVENT_SIZE: usize = 24;

/// The type of an event for a key (`EV_KEY`).
const KEY: u16 = 1;

/// The code of the power button (`KEY_POWER`).
const POWER: u16 = 116;

/// The value of an event for a key that was pressed, and not released.
const PRESSED: i32 = 1;

/// Opens all input devices in non-blocking mode. More than one can have a power button.
pub(super) fn input_devices() -> Vec<File> {
    let entries = fs::read_dir(DEVICES).into_iter().flatten().flatten();
    let events = entries.filter(|entry| {
        let name = entry.file_name();
        name.to_str().is_some_and(|name| name.starts_with("event"))
    });
    let flags = OFlags::NONBLOCK.bits().try_into().unwrap_or_default();
    let open = |path| OpenOptions::new().read(true).custom_flags(flags).open(path);
    events.filter_map(|entry| open(entry.path()).ok()).collect()
}

/// Reads the pending events of a device, and returns whether the power button was pressed. Returns
/// `None` if the device no longer exists.
pub(crate) fn is_pressed(mut device: &File) -> Option<bool> {
    let mut events = [0; EVENT_SIZE * 16];
    match device.read(&mut events) {
        Ok(0) => None,
        Ok(size) => {
            let events = events.get(..size).unwrap_or_default();
            let (events, _) = events.as_chunks::<EVENT_SIZE>();
            Some(events.iter().any(is_power_button))
        }
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Some(false),
        Err(_) => None,
    }
}

/// Returns whether an event reports that the power button was pressed.
fn is_power_button(event: &[u8; EVENT_SIZE]) -> bool {
    let expected = [
        &KEY.to_ne_bytes()[..],
        &POWER.to_ne_bytes(),
        &PRESSED.to_ne_bytes(),
    ];
    event.get(16..) == Some(expected.concat().as_slice())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: u16, code: u16, value: i32) -> [u8; EVENT_SIZE] {
        let mut event = vec![7; 16];
        event.extend(kind.to_ne_bytes());
        event.extend(code.to_ne_bytes());
        event.extend(value.to_ne_bytes());
        event.try_into().unwrap()
    }

    #[test]
    fn only_the_pressed_power_button_counts() {
        assert!(is_power_button(&event(KEY, POWER, PRESSED)));
        assert!(!is_power_button(&event(KEY, POWER, 0)));
        assert!(!is_power_button(&event(KEY, 30, PRESSED)));
        assert!(!is_power_button(&event(0, 0, 0)));
    }
}
