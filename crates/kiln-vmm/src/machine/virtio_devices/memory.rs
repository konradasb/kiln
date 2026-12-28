//! The devices for the guest's memory: the balloon and the hotplug memory.

use kiln_balloon::{Balloon, BalloonSettings};
use kiln_hypervisor::HypervisorError;
use kiln_memory_hotplug::{MemoryHotplug, RequestObserver};
use kiln_spec::{BalloonSpec, VmSpec};
use kiln_units::ByteSize;

use super::{DeviceAssembly, DeviceSubject};
use crate::events::{EventSender, MachineEvent};
use crate::machine::MachineError;
use crate::machine::memory_devices::MemoryGrowth;
use crate::machine::memory_layout::boot_size;

impl DeviceAssembly<'_> {
    /// Adds the balloon.
    pub(super) fn add_balloon(&mut self, spec: &BalloonSpec) -> Result<(), MachineError> {
        let settings = BalloonSettings {
            target: spec.size,
            deflates_on_low_memory: spec.deflate_on_oom,
            is_reporting: spec.free_page_reporting,
        };
        let balloon = Balloon::new(self.done.workers.next()?, settings);
        let balloon = balloon.map_err(MachineError::exhausted(
            "to create an event file descriptor",
        ))?;
        self.done.memory_devices.balloon = Some(self.add(balloon, DeviceSubject::Other));
        Ok(())
    }

    /// Adds the hotplug memory device, if the guest can have more memory.
    pub(super) fn add_memory_growth(&mut self, spec: &VmSpec) -> Result<(), MachineError> {
        let memory = self.board.memory();
        if memory.pluggable().is_none() {
            return Ok(());
        }
        let requested = spec.memory.size.checked_sub(boot_size(memory));
        let device = MemoryHotplug::new(
            self.done.workers.next()?,
            memory.clone(),
            self.board.memory_controller(),
            requested.unwrap_or(ByteSize::ZERO),
            Box::new(self.events.clone()),
        );
        if let Some(device) = device {
            let device = self.add(device, DeviceSubject::Other);
            self.done.memory_devices.growth = Some(MemoryGrowth::new(device, memory));
        }
        Ok(())
    }
}

/// The device reports to the owner of the machine.
impl RequestObserver for EventSender {
    fn request_fulfilled(&self, plugged: ByteSize) {
        self.send(MachineEvent::MemoryResized { plugged });
    }

    fn memory_not_restored(&self, source: HypervisorError) {
        self.send(MachineEvent::MemoryNotRestored { source });
    }
}
