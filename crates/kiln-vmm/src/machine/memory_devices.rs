//! The devices that change the memory size of a running guest.
//!
//! These devices contain the current sizes, and the spec of the machine the requested ones.

use std::sync::Arc;

use kiln_balloon::Balloon;
use kiln_memory::GuestMemory;
use kiln_memory_hotplug::{HeldBlocks, MemoryHotplug};
use kiln_units::ByteSize;

use super::MachineError;
use super::memory_layout::boot_size;

/// The memory devices of a guest.
#[derive(Clone, Debug, Default)]
pub(crate) struct MemoryDevices {
    /// The balloon, if there is one.
    pub(super) balloon: Option<Arc<Balloon>>,
    /// The hotplug memory, if there is any.
    pub(super) growth: Option<MemoryGrowth>,
}

/// The hotplug memory of a guest.
#[derive(Clone, Debug)]
pub(crate) struct MemoryGrowth {
    /// The device.
    device: Arc<MemoryHotplug>,
    /// The memory size at the boot.
    boot_size: ByteSize,
}

impl MemoryDevices {
    /// Returns the balloon.
    pub(crate) fn balloon(&self) -> Option<&Balloon> {
        self.balloon.as_deref()
    }

    /// Returns the hotplug memory.
    pub(crate) fn growth(&self) -> Option<&MemoryGrowth> {
        self.growth.as_ref()
    }

    /// Keeps the plugged memory as it is until the drop of the returned value, which must be on the
    /// control thread. Returns `None` without hotplug memory.
    pub(super) fn hold(&self) -> Option<HeldBlocks> {
        let growth = self.growth.as_ref()?;
        Some(growth.device.hold_blocks())
    }

    /// Unplugs all hotplug memory, unless it is [held](Self::hold). The guest must be paused and
    /// must not continue.
    pub(super) fn reset(&self) -> Result<(), MachineError> {
        match &self.growth {
            Some(growth) => Ok(growth.device.take_all()?),
            None => Ok(()),
        }
    }
}

impl MemoryGrowth {
    /// Creates the hotplug memory of a guest with this memory.
    pub(super) fn new(device: Arc<MemoryHotplug>, memory: &GuestMemory) -> Self {
        Self {
            device,
            boot_size: boot_size(memory),
        }
    }

    /// Returns the memory size at the boot, which is also the minimum size.
    pub(crate) fn boot_size(&self) -> ByteSize {
        self.boot_size
    }

    /// Returns the current memory size.
    pub(crate) fn current_size(&self) -> ByteSize {
        let plugged = self.device.plugged();
        self.boot_size.checked_add(plugged).unwrap_or(plugged)
    }

    /// Requests a new total size from the guest. Returns `None` without a request if the size is
    /// below the size at the boot.
    pub(crate) fn request(&self, size: ByteSize) -> Option<()> {
        self.device.request(size.checked_sub(self.boot_size)?);
        Some(())
    }
}
