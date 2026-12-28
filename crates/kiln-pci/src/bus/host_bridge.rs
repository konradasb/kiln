//! The host bridge, which guests require to detect the bus.

use super::{BAR_COUNT, BarRanges, Function};
use crate::{Configuration, Identity};

/// The host bridge. It has no registers besides its configuration space.
#[derive(Debug)]
pub(super) struct HostBridge(Configuration);

impl HostBridge {
    /// Returns a host bridge with the identity of QEMU's PCI Express host bridge.
    pub(super) fn new() -> Self {
        Self::with_identity(0x1b36, 0x0008)
    }

    /// Returns a host bridge with the identity that EDK2 defines as `CLOUDHV_DEVICE_ID`.
    pub(super) fn for_firmware() -> Self {
        Self::with_identity(0x8086, 0x0d57)
    }

    /// Returns a host bridge with these IDs.
    fn with_identity(vendor: u16, device: u16) -> Self {
        Self(Configuration::new(&Identity {
            vendor,
            device,
            class: [0x06, 0x00, 0x00],
            ..Identity::default()
        }))
    }
}

impl Function for HostBridge {
    fn read_configuration(&self, offset: usize, data: &mut [u8]) {
        self.0.read(offset, data);
    }

    fn write_configuration(&self, _offset: usize, _data: &[u8]) {}

    fn has_live_configuration(&self) -> bool {
        false
    }

    fn bars(&self) -> BarRanges {
        [None; BAR_COUNT]
    }

    fn read_bar(&self, _bar: usize, _offset: u64, _data: &mut [u8]) {}

    fn write_bar(&self, _bar: usize, _offset: u64, _data: &[u8]) {}
}
