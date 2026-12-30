//! The configuration space of a function: its identity, its capabilities and its BAR.
//!
//! The space is an array of bytes with a mask of the writable bits. The mask also implements BAR
//! sizing: the guest writes all ones to the BAR, and the bits that remain zero give the size.

use kiln_bus::BusRange;

/// The size of the implemented part, in bytes. The rest of the 4 KiB of PCI Express reads as zero,
/// which means that there are no extended capabilities.
const SIZE: usize = 256;

/// The offset of the command register.
const COMMAND: usize = 0x04;

/// The command bit that enables memory accesses to the BAR.
const COMMAND_MEMORY: u16 = 1 << 1;

/// The writable command bits: memory accesses, bus mastering and the mask of legacy interrupts.
const COMMAND_WRITABLE: u16 = COMMAND_MEMORY | 1 << 2 | 1 << 10;

/// The offset of the status register.
const STATUS: usize = 0x06;

/// The status bit that announces a capability list.
const STATUS_HAS_CAPABILITIES: u8 = 1 << 4;

/// The offset of the first BAR. A 64-bit BAR also occupies the next register.
const BAR: usize = 0x10;

/// The mask of the type bits of a BAR.
const BAR_KIND_BITS: u64 = 0b1111;

/// The offset of the pointer to the first capability.
const FIRST_CAPABILITY: usize = 0x34;

/// The offset of the interrupt line register, which only the guest uses.
const INTERRUPT_LINE: usize = 0x3c;

/// The size of the header. The capabilities follow it.
const HEADER_SIZE: usize = 0x40;

/// The size of the address in a BAR.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BarWidth {
    /// The BAR accepts only addresses below 4 GiB. Firmware assigns a new address to each BAR, and
    /// places 64-bit BARs above the RAM, outside of [`PciBus::BAR_ADDRESSES`].
    ///
    /// [`PciBus::BAR_ADDRESSES`]: crate::PciBus::BAR_ADDRESSES
    Bits32,
    /// The BAR accepts all addresses.
    #[default]
    Bits64,
}

impl BarWidth {
    /// Returns the type bits of a memory BAR.
    fn kind(self) -> u64 {
        match self {
            Self::Bits32 => 0,
            Self::Bits64 => 0b0100,
        }
    }

    /// Returns the mask of the bits that the BAR has.
    fn mask(self) -> u64 {
        match self {
            Self::Bits32 => u32::MAX.into(),
            Self::Bits64 => u64::MAX,
        }
    }
}

/// The identity of a function.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Identity {
    /// The vendor ID.
    pub vendor: u16,
    /// The device ID.
    pub device: u16,
    /// The class, the subclass and the programming interface.
    pub class: [u8; 3],
    /// The revision ID.
    pub revision: u8,
    /// The subsystem vendor ID.
    pub subsystem_vendor: u16,
    /// The subsystem ID.
    pub subsystem: u16,
}

/// The type of a capability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CapabilityId {
    /// A vendor-specific capability.
    Vendor,
    /// MSI-X.
    Msix,
}

impl CapabilityId {
    /// Returns the capability ID.
    fn number(self) -> u8 {
        match self {
            Self::Vendor => 0x09,
            Self::Msix => 0x11,
        }
    }
}

/// The configuration space of a function with at most one BAR.
#[derive(Clone, Debug)]
pub struct Configuration {
    /// The content, as the guest reads it.
    bytes: [u8; SIZE],
    /// The mask of the writable bits.
    writable: [u8; SIZE],
    /// The size of the BAR in bytes, or zero if there is no BAR.
    bar_size: u64,
    /// The offset of the last next-capability pointer.
    next_link: usize,
    /// The end of the last capability.
    end: usize,
}

impl Configuration {
    /// Returns the configuration space of a function without a BAR.
    #[must_use]
    pub fn new(identity: &Identity) -> Self {
        let mut configuration = Self {
            bytes: [0; SIZE],
            writable: [0; SIZE],
            bar_size: 0,
            next_link: FIRST_CAPABILITY,
            end: HEADER_SIZE,
        };
        let [class, subclass, interface] = identity.class;
        configuration.set(0x00, &identity.vendor.to_le_bytes());
        configuration.set(0x02, &identity.device.to_le_bytes());
        configuration.set(0x08, &[identity.revision, interface, subclass, class]);
        configuration.set(0x2c, &identity.subsystem_vendor.to_le_bytes());
        configuration.set(0x2e, &identity.subsystem.to_le_bytes());
        configuration.allow_writes(COMMAND, &COMMAND_WRITABLE.to_le_bytes());
        configuration.allow_writes(INTERRUPT_LINE, &[0xff]);
        configuration
    }

    /// Adds a BAR with this initial range. The size must be a power of two of at least 16, and the
    /// start a multiple of the size. A 32-bit BAR must start below 4 GiB.
    pub fn add_bar(&mut self, range: BusRange, width: BarWidth) {
        self.bar_size = range.size;
        self.set(BAR, &(range.start | width.kind()).to_le_bytes());
        let writable = !range.size.saturating_sub(1) & !BAR_KIND_BITS & width.mask();
        self.allow_writes(BAR, &writable.to_le_bytes());
    }

    /// Adds a capability, and returns its offset. The body starts two bytes after the offset.
    /// Returns `None` if there is not enough space.
    pub fn add_capability(&mut self, id: CapabilityId, body: &[u8]) -> Option<u8> {
        let start = self.end;
        let offset = u8::try_from(start).ok()?;
        let end = start.checked_add(2)?.checked_add(body.len())?;
        if end > SIZE {
            return None;
        }
        self.set(self.next_link, &[offset]);
        self.set(start, &[id.number()]);
        self.set(start.saturating_add(2), body);
        if let Some(status) = self.bytes.get_mut(STATUS) {
            *status |= STATUS_HAS_CAPABILITIES;
        }
        self.next_link = start.saturating_add(1);
        self.end = end.next_multiple_of(4);
        Some(offset)
    }

    /// Makes the bits writable that are set in `mask`, starting at `offset`.
    pub fn allow_writes(&mut self, offset: usize, mask: &[u8]) {
        let writable = self.writable.iter_mut().skip(offset);
        for (writable, mask) in writable.zip(mask) {
            *writable = *mask;
        }
    }

    /// Reads as the guest does.
    pub fn read(&self, offset: usize, data: &mut [u8]) {
        let bytes = self.bytes.get(offset..).unwrap_or_default();
        let (known, beyond) = data.split_at_mut(data.len().min(bytes.len()));
        known.copy_from_slice(&bytes[..known.len()]);
        beyond.fill(0);
    }

    /// Reads a 16-bit register.
    #[must_use]
    pub fn read_u16(&self, offset: usize) -> u16 {
        let mut bytes = [0; 2];
        self.read(offset, &mut bytes);
        u16::from_le_bytes(bytes)
    }

    /// Reads a 32-bit register.
    #[must_use]
    pub fn read_u32(&self, offset: usize) -> u32 {
        let mut bytes = [0; 4];
        self.read(offset, &mut bytes);
        u32::from_le_bytes(bytes)
    }

    /// Writes as the guest does. Read-only bits keep their values.
    pub fn write(&mut self, offset: usize, data: &[u8]) {
        let bytes = self.bytes.get_mut(offset..).unwrap_or_default();
        let writable = self.writable.get(offset..).unwrap_or_default();
        for ((byte, writable), value) in bytes.iter_mut().zip(writable).zip(data) {
            *byte = *byte & !writable | value & writable;
        }
    }

    /// Returns the address range of the BAR, or `None` if there is no BAR or the guest has disabled
    /// it.
    #[must_use]
    pub fn bar(&self) -> Option<BusRange> {
        let is_on = self.read_u16(COMMAND) & COMMAND_MEMORY != 0;
        let mut address = [0; 8];
        self.read(BAR, &mut address);
        (is_on && self.bar_size > 0).then_some(BusRange {
            start: u64::from_le_bytes(address) & !BAR_KIND_BITS,
            size: self.bar_size,
        })
    }

    /// Returns the content for a snapshot. A restore writes it back with [`Self::write`], which
    /// ignores changes to read-only bits.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Writes to any bits, including read-only ones.
    fn set(&mut self, offset: usize, values: &[u8]) {
        for (byte, value) in self.bytes.iter_mut().skip(offset).zip(values) {
            *byte = *value;
        }
    }
}

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const RANGE: BusRange = BusRange {
        start: 0xc010_0000,
        size: 0x2_0000,
    };

    fn configuration() -> Configuration {
        let mut configuration = Configuration::new(&Identity {
            vendor: 0x1af4,
            device: 0x1042,
            class: [0x01, 0x80, 0x00],
            revision: 1,
            subsystem_vendor: 0x1af4,
            subsystem: 0x0040,
        });
        configuration.add_bar(RANGE, BarWidth::Bits64);
        configuration
    }

    #[test]
    fn it_says_what_the_function_is() {
        let configuration = configuration();
        assert_eq!(configuration.read_u32(0x00), 0x1042_1af4);
        assert_eq!(configuration.read_u32(0x08), 0x0180_0001);
        assert_eq!(configuration.read_u32(0x2c), 0x0040_1af4);
        assert_eq!(configuration.read_u32(0x100), 0);
        // The access covers part of the last register and bytes beyond the end.
        assert_eq!(configuration.read_u32(0xfe), 0);
    }

    #[test]
    fn a_guest_can_size_and_move_the_bar() {
        let mut configuration = configuration();
        assert_eq!(configuration.bar(), None);
        configuration.write(COMMAND, &[0xff, 0xff]);
        assert_eq!(configuration.read_u16(COMMAND), 0x0406);
        assert_eq!(configuration.bar(), Some(RANGE));
        configuration.write(BAR, &[0xff; 8]);
        assert_eq!(configuration.read_u32(BAR), 0xfffe_0004);
        assert_eq!(configuration.read_u32(BAR + 4), 0xffff_ffff);
        // OpenBSD writes ones only to the address bits.
        configuration.write(BAR, &0xffff_fff0_u32.to_le_bytes());
        assert_eq!(configuration.read_u32(BAR), 0xfffe_0004);
        configuration.write(BAR, &0x12_3456_789f_u64.to_le_bytes());
        let start = 0x12_3456_0000 & !(RANGE.size - 1);
        assert_eq!(configuration.bar().unwrap().start, start);
        // There is no second BAR.
        configuration.write(BAR + 8, &[0xff; 4]);
        assert_eq!(configuration.read_u32(BAR + 8), 0);
    }

    #[test]
    fn a_32_bit_bar_has_no_upper_half() {
        let mut configuration = Configuration::new(&Identity::default());
        configuration.add_bar(RANGE, BarWidth::Bits32);
        configuration.write(COMMAND, &[0xff, 0xff]);
        assert_eq!(configuration.bar(), Some(RANGE));
        configuration.write(BAR, &[0xff; 8]);
        assert_eq!(configuration.read_u32(BAR), 0xfffe_0000);
        assert_eq!(configuration.read_u32(BAR + 4), 0);
        configuration.write(BAR, &0xd000_0000_u32.to_le_bytes());
        assert_eq!(configuration.bar().unwrap().start, 0xd000_0000);
    }

    #[test]
    fn a_function_without_a_bar_has_no_addresses() {
        let mut configuration = Configuration::new(&Identity::default());
        configuration.write(COMMAND, &[0xff, 0xff]);
        configuration.write(BAR, &0xd000_0000_u32.to_le_bytes());
        assert_eq!(configuration.bar(), None);
    }

    #[test]
    fn a_guest_can_note_the_interrupt_line_but_not_the_pin() {
        let mut configuration = configuration();
        configuration.write(INTERRUPT_LINE, &[11, 1]);
        assert_eq!(configuration.read_u16(INTERRUPT_LINE), 11);
    }

    #[test]
    fn capabilities_are_a_list() {
        let mut configuration = configuration();
        assert_eq!(configuration.read_u16(STATUS), 0);
        let first = configuration.add_capability(CapabilityId::Vendor, &[5, 6, 7]);
        let second = configuration.add_capability(CapabilityId::Msix, &[8; 10]);
        assert_eq!((first, second), (Some(0x40), Some(0x48)));
        assert_eq!(configuration.read_u16(STATUS), 0x0010);
        assert_eq!(configuration.read_u16(FIRST_CAPABILITY), 0x40);
        assert_eq!(configuration.read_u32(0x40), 0x0605_4809);
        assert_eq!(configuration.read_u32(0x48), 0x0808_0011);
        let too_long = configuration.add_capability(CapabilityId::Vendor, &[0; 200]);
        assert_eq!(too_long, None);
        assert_eq!(configuration.read_u32(0x48), 0x0808_0011);
        // The last capability can end at the end of the space.
        let last = configuration.add_capability(CapabilityId::Vendor, &[9; SIZE - 0x54 - 2]);
        assert_eq!(last, Some(0x54));
        assert_eq!(configuration.read_u32(0xfc), 0x0909_0909);
        let beyond = configuration.add_capability(CapabilityId::Vendor, &[]);
        assert_eq!(beyond, None);
    }

    proptest! {
        #[test]
        fn only_what_is_writable_changes(
            writes in prop::collection::vec(
                (0_usize..300, prop::collection::vec(any::<u8>(), 0..9)), 0..40),
        ) {
            let original = configuration();
            let mut changed = original.clone();
            for (offset, data) in writes {
                changed.write(offset, &data);
            }
            for (index, writable) in original.writable.iter().enumerate() {
                prop_assert_eq!(changed.bytes[index] & !writable, original.bytes[index] & !writable);
            }
            let mut restored = original;
            restored.write(0, changed.as_bytes());
            prop_assert_eq!(restored.as_bytes(), changed.as_bytes());
        }
    }
}
