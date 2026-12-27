//! Register layout of the BAR, and the capabilities that describe the layout to the guest.

use std::ops::Range;

use kiln_pci::{CapabilityId, Configuration, MSIX_CONTROL_WRITABLE, Msix};

use super::TransportError;
use crate::front_end::COMMON_REGISTERS_SIZE;

/// Size of the BAR in bytes.
pub(super) const BAR_SIZE: u64 = 0x1_0000;

/// Distance between the doorbells of two queues in bytes.
const DOORBELL_SPACING: u32 = 4;

/// Maximum number of queues of a device, limited by the space for doorbells.
pub(super) const MAX_QUEUES: usize = 0x1000 / 4;

/// A region of the BAR.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Region {
    /// The common registers.
    Common,
    /// The ISR status.
    InterruptStatus,
    /// The device-specific registers.
    Device,
    /// The doorbells of the queues.
    Doorbells,
    /// The MSI-X pending bit array.
    MsixPending,
    /// The MSI-X table.
    MsixTable,
}

impl Region {
    /// All regions.
    const ALL: [Self; 6] = [
        Self::Common,
        Self::InterruptStatus,
        Self::Device,
        Self::Doorbells,
        Self::MsixPending,
        Self::MsixTable,
    ];

    /// Returns the offsets of the region in the BAR.
    fn offsets(self) -> Range<u32> {
        match self {
            Self::Common => 0x0000..0x1000,
            Self::InterruptStatus => 0x1000..0x2000,
            Self::Device => 0x2000..0x3000,
            Self::Doorbells => 0x3000..0x4000,
            Self::MsixPending => 0x4000..0x5000,
            Self::MsixTable => 0x8000..0x1_0000,
        }
    }

    /// Returns the region at `offset`, and the offset within the region.
    pub(super) fn find(offset: u64) -> Option<(Self, u64)> {
        Self::ALL.into_iter().find_map(|region| {
            let offsets = region.offsets();
            let within = offset.checked_sub(offsets.start.into())?;
            (offset < offsets.end.into()).then_some((region, within))
        })
    }
}

/// Returns the BAR offset of the doorbell of a queue.
pub(super) fn doorbell(queue: usize) -> u64 {
    // A device has at most 1024 queues.
    let queue = u32::try_from(queue).unwrap_or(u32::MAX);
    let offset = queue.saturating_mul(DOORBELL_SPACING);
    u64::from(Region::Doorbells.offsets().start.saturating_add(offset))
}

/// Returns the queue for an offset within the doorbell region.
pub(super) fn queue_of_doorbell(offset: u64) -> usize {
    let queue = offset.checked_div(DOORBELL_SPACING.into());
    queue
        .and_then(|queue| usize::try_from(queue).ok())
        .unwrap_or(usize::MAX)
}

/// Offsets of the capabilities with writable fields.
#[derive(Clone, Copy, Debug)]
pub(super) struct Capabilities {
    /// MSI-X message control register.
    pub(super) msix_control: usize,
    /// PCI configuration access capability, the window into the BAR.
    pub(super) window: usize,
}

impl Capabilities {
    /// Position of the BAR offset in the window.
    pub(super) const WINDOW_OFFSET: usize = 8;
    /// Position of the access length in the window.
    pub(super) const WINDOW_LENGTH: usize = 12;
    /// Position of the data in the window.
    pub(super) const WINDOW_DATA: usize = 16;

    /// Adds the capabilities to the configuration space.
    pub(super) fn add(
        configuration: &mut Configuration,
        msix: &Msix,
    ) -> Result<Self, TransportError> {
        let mut add = |id, body: &[u8]| {
            let offset = configuration.add_capability(id, body);
            offset.ok_or(TransportError::TooManyCapabilities)
        };
        let table = Region::MsixTable.offsets().start;
        let pending = Region::MsixPending.offsets().start;
        let msix = add(CapabilityId::Msix, &msix.capability(table, pending))?;
        let common = u32::try_from(COMMON_REGISTERS_SIZE).unwrap_or(u32::MAX);
        add(
            CapabilityId::Vendor,
            &region(1, Region::Common, common, &[]),
        )?;
        let spacing = DOORBELL_SPACING.to_le_bytes();
        let doorbells = region(2, Region::Doorbells, 0x1000, &spacing);
        add(CapabilityId::Vendor, &doorbells)?;
        add(
            CapabilityId::Vendor,
            &region(3, Region::InterruptStatus, 1, &[]),
        )?;
        add(
            CapabilityId::Vendor,
            &region(4, Region::Device, 0x1000, &[]),
        )?;
        let window = add(CapabilityId::Vendor, &region(5, Region::Common, 0, &[0; 4]))?;
        let capabilities = Self {
            msix_control: usize::from(msix).saturating_add(2),
            window: window.into(),
        };
        let control = MSIX_CONTROL_WRITABLE.to_le_bytes();
        configuration.allow_writes(capabilities.msix_control, &control);
        // The writable fields are the BAR index, the offset, the length and the data.
        let window = capabilities.window;
        configuration.allow_writes(window.saturating_add(4), &[0xff]);
        configuration.allow_writes(window.saturating_add(Self::WINDOW_OFFSET), &[0xff; 12]);
        Ok(capabilities)
    }
}

/// Returns the body of a virtio capability that describes a region of the BAR. `kind` is `cfg_type`
/// in the virtio specification.
fn region(kind: u8, region: Region, length: u32, rest: &[u8]) -> Vec<u8> {
    // The length includes the two-byte PCI capability header.
    let size = 16_usize.saturating_add(rest.len());
    let mut body = vec![u8::try_from(size).unwrap_or(u8::MAX), kind, 0, 0, 0, 0];
    body.extend(region.offsets().start.to_le_bytes());
    body.extend(length.to_le_bytes());
    body.extend(rest);
    body
}
