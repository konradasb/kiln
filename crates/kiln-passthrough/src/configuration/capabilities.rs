//! The capabilities of a function: those that Kiln provides, and those that the guest cannot use.

use std::ops::Range;

use kiln_pci::MSIX_CONTROL_WRITABLE;

use super::{
    CONVENTIONAL_SIZE, EXPRESS_SIZE, FIRST_CAPABILITY, GuestConfiguration, HEADER_SIZE, byte, word,
};

/// The capability ID of power management.
const POWER_MANAGEMENT: u8 = 0x01;

/// The capability ID of MSI.
const MSI: u8 = 0x05;

/// The capability ID of MSI-X.
const MSIX: u8 = 0x11;

/// The bit of the power state register which declares that the function keeps its state when the
/// guest returns to `D0`. Otherwise a driver would take this for a reset.
const NO_SOFT_RESET: u8 = 1 << 3;

/// The bits of the power state register with the state.
const POWER_STATE: u8 = 0b11;

/// The extended capabilities that the guest cannot use, by their IDs:
///
/// - ARI (`0x0e`), because the guest sees only one function of the device;
/// - ATS (`0x0f`), PRI (`0x13`) and PASID (`0x1b`), because the guest has no IOMMU;
/// - SR-IOV (`0x10`), because Kiln does not provide the virtual functions;
/// - resizable BARs (`0x15` and `0x24`), because the size of a BAR is fixed.
const HIDDEN_EXTENDED: [u16; 7] = [0x0e, 0x0f, 0x10, 0x13, 0x15, 0x1b, 0x24];

/// The offset of the MSI-X control register in its capability, and that of MSI.
pub(crate) const MESSAGE_CONTROL: usize = 2;

/// The position of the MSI-X table and the pending bits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct MsixPlace {
    /// The offset of the capability.
    pub(crate) capability: usize,
    /// The number of vectors.
    pub(crate) vectors: u16,
    /// The BAR and the offset of the table.
    pub(crate) table: (usize, u64),
    /// The BAR and the offset of the pending bits.
    pub(crate) pending: (usize, u64),
}

impl MsixPlace {
    /// Returns the BARs and the ranges of the table and of the pending bits.
    pub(super) fn ranges(&self) -> [(usize, Range<u64>); 2] {
        [
            (self.table, self.table_size()),
            (self.pending, self.pending_size()),
        ]
        .map(|((bar, start), size)| (bar, start..start.saturating_add(size)))
    }

    /// Returns the size of the table.
    pub(crate) fn table_size(&self) -> u64 {
        u64::from(self.vectors).saturating_mul(16)
    }

    /// Returns the size of the pending bits.
    pub(crate) fn pending_size(&self) -> u64 {
        u64::from(self.vectors).div_ceil(64).saturating_mul(8)
    }
}

/// The position and the format of the MSI capability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct MsiPlace {
    /// The offset of the capability.
    pub(crate) capability: usize,
    /// Whether the message address has 64 bits.
    pub(crate) is_64_bit: bool,
}

/// The type of interrupts that the guest can use, and its capability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InterruptPlace {
    /// MSI-X.
    Msix(MsixPlace),
    /// MSI, for a function without MSI-X.
    Msi(MsiPlace),
}

impl GuestConfiguration {
    /// Provides the bytes of capabilities that Kiln controls, and hides MSI if there is MSI-X.
    pub(super) fn add_capabilities(&mut self, space: &[u8]) {
        let mut found = Vec::new();
        let mut offset = usize::from(byte(space, FIRST_CAPABILITY) & !0b11);
        // The function controls the links, which can form a loop.
        while (HEADER_SIZE..CONVENTIONAL_SIZE).contains(&offset)
            && found.iter().all(|(_, known)| *known != offset)
        {
            found.push((byte(space, offset), offset));
            offset = usize::from(byte(space, offset.saturating_add(1)) & !0b11);
        }
        let msix = found.iter().find(|(id, _)| *id == MSIX);
        let msix = msix.and_then(|(_, offset)| self.msix_place(space, *offset));
        let mut link = FIRST_CAPABILITY;
        for (id, offset) in found {
            match id {
                MSI if msix.is_some() => continue,
                MSI => self.add_msi(space, offset),
                MSIX if msix.is_none() => continue,
                MSIX => {
                    let count = word(space, offset) >> 16 & 0x7ff;
                    let count = u16::try_from(count).unwrap_or(0).to_le_bytes();
                    let writable = MSIX_CONTROL_WRITABLE.to_le_bytes();
                    self.provide(offset.saturating_add(MESSAGE_CONTROL), &count, &writable);
                }
                POWER_MANAGEMENT => {
                    self.provide(offset.saturating_add(4), &[NO_SOFT_RESET], &[POWER_STATE]);
                }
                _ => {}
            }
            // The conversion cannot fail, because the offset is below 256.
            self.provide(link, &[u8::try_from(offset).unwrap_or(0)], &[]);
            link = offset.saturating_add(1);
        }
        self.provide(link, &[0], &[]);
        if let Some(place) = msix {
            self.interrupts = Some(InterruptPlace::Msix(place));
        }
    }

    /// Returns the position of the MSI-X table, or `None` if it is not in a BAR of the guest.
    fn msix_place(&self, space: &[u8], capability: usize) -> Option<MsixPlace> {
        let control = word(space, capability) >> 16;
        // The conversion cannot fail, because the field has 11 bits.
        let vectors = u16::try_from(control & 0x7ff).ok()?.checked_add(1)?;
        let position = |offset: usize| {
            let register = word(space, capability.checked_add(offset)?);
            let bar = usize::try_from(register & 0b111).ok()?;
            Some((bar, u64::from(register & !0b111)))
        };
        let place = MsixPlace {
            capability,
            vectors,
            table: position(4)?,
            pending: position(8)?,
        };
        let is_inside = place.ranges().iter().all(|(bar, range)| {
            let bar = self.bars.get(*bar).and_then(Option::as_ref);
            bar.is_some_and(|bar| range.end <= bar.size)
        });
        is_inside.then_some(place)
    }

    /// Provides the capability of MSI with one message and without a mask.
    fn add_msi(&mut self, space: &[u8], offset: usize) {
        /// The control bit for addresses with 64 bits.
        const IS_64_BIT: u8 = 1 << 7;
        /// The control bit for a mask of each message.
        const HAS_MASK: u8 = 1 << 0;
        let control = byte(space, offset.saturating_add(2));
        let is_64_bit = control & IS_64_BIT != 0;
        let has_mask = byte(space, offset.saturating_add(3)) & HAS_MASK != 0;
        let mut values = vec![control & IS_64_BIT, 0];
        let mut writable = vec![1, 0, 0xfc, 0xff, 0xff, 0xff];
        if is_64_bit {
            writable.extend([0xff; 4]);
        }
        writable.extend([0xff; 2]);
        // The mask and the pending bits read as 0.
        let size = writable.len().saturating_add(if has_mask { 10 } else { 0 });
        values.resize(size, 0);
        self.provide(offset.saturating_add(MESSAGE_CONTROL), &values, &writable);
        self.interrupts = Some(InterruptPlace::Msi(MsiPlace {
            capability: offset,
            is_64_bit,
        }));
    }

    /// Hides the extended capabilities that the guest cannot use.
    pub(super) fn hide_extended_capabilities(&mut self, space: &[u8]) {
        let mut previous: Option<(usize, u32)> = None;
        let mut offset = CONVENTIONAL_SIZE;
        // Each capability has at least 8 bytes, which limits the number of steps in a loop.
        for _ in 0..EXPRESS_SIZE / 8 {
            let header = word(space, offset);
            // The conversions cannot fail, because the fields have 16 and 12 bits.
            let id = u16::try_from(header & 0xffff).unwrap_or(0);
            let next = usize::try_from(header >> 20).unwrap_or(0) & !0b11;
            if HIDDEN_EXTENDED.contains(&id) {
                if let Some((link, kept)) = previous {
                    let kept = kept & 0xf_ffff | header & 0xfff0_0000;
                    self.provide(link, &kept.to_le_bytes(), &[]);
                    previous = Some((link, kept));
                } else {
                    // The first capability has a fixed place. The ID 0 marks an empty one.
                    let empty = header & 0xfff0_0000;
                    self.provide(offset, &empty.to_le_bytes(), &[]);
                    previous = Some((offset, empty));
                }
            } else {
                previous = Some((offset, header));
            }
            if next < CONVENTIONAL_SIZE || next >= space.len() {
                break;
            }
            offset = next;
        }
    }
}
