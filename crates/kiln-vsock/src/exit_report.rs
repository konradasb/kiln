//! The exit code that the init process of a guest reports.
//!
//! The guest attempts a connection to one of 256 reserved host ports, whose number contains the
//! exit code. The device records it, and refuses the connection like that to any closed port. The
//! report therefore needs no host program, and the guest cannot occupy resources of the host with
//! it. The value is as untrusted as all others from the guest.

use std::sync::atomic::{AtomicU16, Ordering};

/// The host port for the exit code 0. The port for another exit code is higher by its number.
/// `kiln-agent-protocol` has the same constant for the guest.
pub const FIRST_EXIT_PORT: u32 = 0x6b69_0000;

/// The last report of the guest.
#[derive(Debug, Default)]
pub(crate) struct ExitReport {
    /// The exit code plus one, or 0 if there is no report.
    number: AtomicU16,
}

impl ExitReport {
    /// Records the exit code for a connection to this host port. Other ports have no effect.
    pub(crate) fn record(&self, port: u32) {
        let exit_code = port.checked_sub(FIRST_EXIT_PORT);
        if let Some(exit_code) = exit_code.and_then(|code| u8::try_from(code).ok()) {
            let number = u16::from(exit_code).saturating_add(1);
            self.number.store(number, Ordering::Release);
        }
    }

    /// Discards the report, because a driver starts the device.
    pub(crate) fn clear(&self) {
        self.number.store(0, Ordering::Release);
    }

    /// Returns the exit code, if the guest has reported one.
    pub(crate) fn exit_code(&self) -> Option<u8> {
        let number = self.number.load(Ordering::Acquire).checked_sub(1)?;
        u8::try_from(number).ok()
    }
}
