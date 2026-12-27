//! Devices with registers of one byte.

/// A device with registers of one byte. A wider access is split into accesses to consecutive
/// registers, as on the ISA bus.
pub(crate) trait ByteRegisters {
    /// Reads the register at an offset.
    fn read_register(&self, offset: u64) -> u8;

    /// Writes the register at an offset.
    fn write_register(&self, offset: u64, value: u8);
}

/// Reads consecutive registers into `data`.
pub(crate) fn read(device: &impl ByteRegisters, offset: u64, data: &mut [u8]) {
    for (offset, byte) in (offset..=u64::MAX).zip(data) {
        *byte = device.read_register(offset);
    }
}

/// Writes `data` to consecutive registers.
pub(crate) fn write(device: &impl ByteRegisters, offset: u64, data: &[u8]) {
    for (offset, byte) in (offset..=u64::MAX).zip(data) {
        device.write_register(offset, *byte);
    }
}
