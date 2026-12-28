//! The disks.

use std::path::Path;
use std::sync::Arc;

use kiln_block::{Block, Disk, DiskError, IoMethod, OverlayLocation};
use kiln_spec::DiskSpec;

use super::{DeviceAssembly, DeviceSubject};
use crate::MachineEvent;
use crate::machine::MachineError;

impl DeviceAssembly<'_> {
    /// Adds a disk.
    pub(in crate::machine) fn add_disk(
        &mut self,
        spec: &DiskSpec,
        disk: Disk,
    ) -> Result<(), MachineError> {
        let events = self.events.clone();
        let id = spec.id.clone().unwrap_or_default();
        let stop_vm = move |socket: &Path, source| {
            events.send(MachineEvent::DiskNotServed {
                id: id.clone(),
                path: socket.to_owned(),
                source,
            });
        };
        disk.start_fetching(stop_vm, &self.done.io_devices.rings)
            .map_err(|source| error_of_disk(spec, source))?;
        let io_method = IoMethod::of_disk(&disk, &self.done.io_devices.rings);
        let queues = self.done.workers.of_disk(io_method, spec.queues)?;
        let limits = self.done.io_devices.limiters.of_disk(spec);
        let rings = Arc::clone(&self.done.io_devices.rings);
        let block = Block::new(queues, disk, io_method, rings, limits);
        let block = block.map_err(|source| error_of_disk(spec, source))?;
        let subject = DeviceSubject::Disk {
            id: spec.id.clone().unwrap_or_default(),
            path: spec.path.clone(),
        };
        let block = self.add(block, subject);
        self.done.io_devices.disks.push(block);
        Ok(())
    }
}

/// Replaces the overlay of a disk in its spec.
pub(in crate::machine) fn put_overlay(spec: &mut DiskSpec, location: OverlayLocation) {
    (spec.overlay, spec.temporary_overlay) = match location {
        OverlayLocation::File(path) => (Some(path), None),
        OverlayLocation::Temporary(directory) => (None, Some(directory)),
    };
}

/// Returns the error for an overlay.
pub(in crate::machine) fn error_of_overlay(spec: &DiskSpec, source: DiskError) -> MachineError {
    let path = spec.overlay.as_ref().or(spec.temporary_overlay.as_ref());
    MachineError::Overlay {
        id: spec.id.clone().unwrap_or_default(),
        path: path.cloned().unwrap_or_default(),
        source,
    }
}

/// Returns the error for a disk.
pub(in crate::machine) fn error_of_disk(spec: &DiskSpec, source: DiskError) -> MachineError {
    MachineError::Disk {
        id: spec.id.clone().unwrap_or_default(),
        path: spec.path.clone(),
        source,
    }
}
