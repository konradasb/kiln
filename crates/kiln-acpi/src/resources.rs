//! Resource descriptors of a device: memory addresses, I/O ports and interrupts.

use kiln_bus::BusRange;

use crate::AcpiError;

/// The end tag. A checksum of zero means that the list has no checksum.
const END: [u8; 2] = [0x79, 0];

/// Flags: the first and the last address are fixed.
const FIXED: u8 = 1 << 2 | 1 << 3;

/// Flag: the device uses the range itself, and does not pass it on.
const CONSUMER: u8 = 1 << 0;

/// Flag: the memory is writable.
const WRITABLE: u8 = 1 << 0;

/// Flag: the memory is cacheable. Without the flag for writable memory, it is also read-only.
const CACHEABLE: u8 = 1 << 1;

/// The list of resource descriptors of a device.
#[derive(Debug, Default)]
pub(crate) struct Resources(Vec<u8>);

impl Resources {
    /// Adds an address range with registers of the device.
    pub(crate) fn uses_memory(self, range: BusRange) -> Self {
        self.memory(range, FIXED | CONSUMER, WRITABLE)
    }

    /// Adds an address range with read-only memory of the device.
    pub(crate) fn shows_memory(self, range: BusRange) -> Self {
        self.memory(range, FIXED | CONSUMER, CACHEABLE)
    }

    /// Adds an address range that a bridge provides to the devices behind it.
    pub(crate) fn gives_memory(self, range: BusRange) -> Self {
        self.memory(range, FIXED, WRITABLE)
    }

    /// Adds a memory range as an address space descriptor with 64-bit fields.
    fn memory(mut self, range: BusRange, flags: u8, kind: u8) -> Self {
        let last = range.start.saturating_add(range.size.saturating_sub(1));
        self.0.extend([0x8a, 43, 0]);
        self.0.extend([0, flags, kind]);
        // Granularity, first address, last address, translation offset, size.
        for field in [0, range.start, last, 0, range.size] {
            self.0.extend(field.to_le_bytes());
        }
        self
    }

    /// Adds the bus numbers behind a bridge, from 0 to `last`.
    pub(crate) fn gives_buses(mut self, last: u8) -> Self {
        self.0.extend([0x88, 13, 0]);
        self.0.extend([2, FIXED, 0]);
        let last = u16::from(last);
        // The same fields as for memory, but with 16 bits.
        for field in [0, 0, last, 0, last.saturating_add(1)] {
            self.0.extend(field.to_le_bytes());
        }
        self
    }

    /// Adds the I/O ports of the device.
    pub(crate) fn uses_ports(
        mut self,
        device: &'static str,
        range: BusRange,
    ) -> Result<Self, AcpiError> {
        let out_of_reach = |_| AcpiError::AddressOutOfReach {
            device,
            address: range.start,
        };
        let start = u16::try_from(range.start).map_err(out_of_reach)?;
        let size = u8::try_from(range.size).map_err(out_of_reach)?;
        // The flag means that the device decodes all 16 address bits.
        self.0.extend([0x47, 1]);
        // The lowest and the highest possible first port are equal, because it is fixed.
        self.0.extend(start.to_le_bytes());
        self.0.extend(start.to_le_bytes());
        self.0.extend([1, size]);
        Ok(self)
    }

    /// Adds an edge-triggered interrupt of the device.
    pub(crate) fn uses_interrupt(mut self, interrupt: u32) -> Self {
        /// Flag: the interrupt is edge-triggered, active high.
        const EDGE: u8 = 1 << 1;
        self.0.extend([0x89, 6, 0, CONSUMER | EDGE, 1]);
        self.0.extend(interrupt.to_le_bytes());
        self
    }

    /// Returns the encoded list.
    pub(crate) fn into_bytes(mut self) -> Vec<u8> {
        self.0.extend(END);
        self.0
    }
}
