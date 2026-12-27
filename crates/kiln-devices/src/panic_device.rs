//! The register with which the kernel of a guest reports a panic (pvpanic).
//!
//! QEMU defined this device, and Linux and Windows have drivers for it. The driver writes one byte
//! when the kernel panics. The kernel then resets the machine or halts, depending on its
//! configuration. The register is an I/O port on x86-64, and memory-mapped on aarch64.

use std::fmt::Debug;
use std::sync::atomic::{AtomicBool, Ordering};

use kiln_bus::{BusDevice, BusRange};

use crate::registers::{self, ByteRegisters};

/// The receiver of panic reports. A vCPU thread calls it, so it must not wait for a vCPU.
pub trait PanicListener: Debug + Send + Sync {
    /// The guest kernel has panicked. It may still write messages or a crash dump.
    fn guest_panicked(&self);
}

/// The panic register. It reports only the first panic after a reset, so repeated writes by a guest
/// cost only the guest's own time.
#[derive(Debug)]
pub struct PanicDevice {
    /// The receiver of the report.
    listener: Box<dyn PanicListener>,
    /// Whether the kernel has reported a panic since the machine started.
    has_panicked: AtomicBool,
}

impl PanicDevice {
    /// The I/O port of x86-64, which is the same as in QEMU.
    pub const PORTS: BusRange = BusRange {
        start: 0x505,
        size: 1,
    };

    /// The ACPI hardware ID of the device.
    pub const HARDWARE_ID: &str = "QEMU0001";

    /// The event of a panic after which the kernel resets or halts.
    pub const PANICKED: u8 = 1 << 0;

    /// The event of a panic after which the kernel starts a crash kernel, which saves a dump.
    const CRASH_KERNEL_STARTED: u8 = 1 << 1;

    /// The events that a driver can report.
    const EVENTS: u8 = Self::PANICKED | Self::CRASH_KERNEL_STARTED;

    /// Returns a register that reports a panic to `listener`. `has_panicked` is true for a restored
    /// guest whose kernel panicked before the snapshot, which is not reported again.
    #[must_use]
    pub fn new(listener: Box<dyn PanicListener>, has_panicked: bool) -> Self {
        Self {
            listener,
            has_panicked: AtomicBool::new(has_panicked),
        }
    }

    /// Returns whether the guest kernel has panicked since the machine started.
    #[must_use]
    pub fn has_panicked(&self) -> bool {
        self.has_panicked.load(Ordering::Acquire)
    }

    /// Clears the flag for a restart of the machine.
    pub fn reset(&self) {
        self.has_panicked.store(false, Ordering::Release);
    }
}

impl ByteRegisters for PanicDevice {
    /// Returns the events that a driver can report.
    fn read_register(&self, _offset: u64) -> u8 {
        Self::EVENTS
    }

    fn write_register(&self, _offset: u64, value: u8) {
        let is_panic = value & Self::EVENTS != 0;
        if is_panic && !self.has_panicked.swap(true, Ordering::AcqRel) {
            self.listener.guest_panicked();
        }
    }
}

impl BusDevice for PanicDevice {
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
    use std::sync::atomic::AtomicU32;

    use super::*;

    /// Counts the reports.
    #[derive(Clone, Debug, Default)]
    struct Reports(Arc<AtomicU32>);

    impl PanicListener for Reports {
        fn guest_panicked(&self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn a_panic_is_reported_once_until_a_reset() {
        let reports = Reports::default();
        let count = || reports.0.load(Ordering::Relaxed);
        let port = PanicDevice::new(Box::new(reports.clone()), false);
        for _ in 0..3 {
            port.write(0, &[1]);
        }
        assert_eq!(count(), 1);
        port.reset();
        port.write(0, &[2]);
        assert_eq!(count(), 2);
        let restored = PanicDevice::new(Box::new(reports.clone()), true);
        assert!(restored.has_panicked());
        restored.write(0, &[1]);
        assert_eq!(count(), 2);
    }

    #[test]
    fn other_events_are_ignored() {
        let port = PanicDevice::new(Box::new(Reports::default()), false);
        let mut events = [0];
        port.read(0, &mut events);
        assert_eq!(events, [3]);
        for value in 0..=u8::MAX {
            port.write(0, &[value]);
            assert_eq!(port.has_panicked(), value & 3 != 0, "{value:#x}");
            port.reset();
            assert!(!port.has_panicked());
        }
    }
}
