//! The removal of devices that the guest no longer has, and the last writes to the overlays of
//! removed disks.
//!
//! A removal has two parts. The vCPUs are paused only for the first one, which disconnects the
//! devices. The second one can take longer, because it completes the overlays and releases the
//! resources of the host.

use std::sync::Arc;
use std::{io, mem};

use kiln_block::Block;
use kiln_memory::AttachedFile;
use kiln_spec::DiskSpec;
use kiln_vhost_user::VhostUser;

use super::{EjectedDisks, RemovableDevice};
use crate::DeviceKind;
use crate::machine::board::{SlotDevice, SlotlessDevice};
use crate::machine::loader::EndOfWrites;
use crate::machine::parts::last_writes_lost;
use crate::machine::{MachineError, Parts};

/// The removal of devices that the guest no longer has. [`Self::finish`] releases their resources.
#[derive(Debug)]
#[must_use = "the last writes of the guest may be missing in the overlays"]
pub(crate) struct Removal {
    /// The devices.
    devices: Vec<RemovedDevice>,
    /// The end of the writes to the overlays, unless they were complete.
    last_writes: Option<LastWrites>,
}

/// The writes to the overlays of removed disks.
#[derive(Debug)]
struct LastWrites {
    /// The specs of the disks.
    disks: Vec<DiskSpec>,
    /// The end of the writes.
    end: EndOfWrites,
}

impl LastWrites {
    /// Waits for the writes. Returns and logs the error of each incomplete overlay.
    fn finish(self) -> Vec<MachineError> {
        let results = self.end.wait().unwrap_or_else(|error| {
            // Without the thread, it is unknown which writes are complete.
            let lost = |_: &_| Err(io::Error::other(error.to_string()));
            self.disks.iter().map(lost).collect()
        });
        let results = self.disks.iter().zip(results);
        let errors =
            results.filter_map(|(disk, result)| Some(last_writes_lost(disk, result.err()?)));
        errors.inspect(|error| log::error!("{error}")).collect()
    }
}

/// A device that the guest no longer has.
#[derive(Debug)]
struct RemovedDevice {
    /// The disk and its spec, if the device is one. The disk keeps the overlay open.
    disk: Option<(Arc<Block>, DiskSpec)>,
    /// The device of the host, if the device is one.
    host_device: Option<SlotlessDevice>,
    /// The image, if the device is a pmem device. The guest memory does not contain it any more.
    image: Option<AttachedFile>,
    /// The device, if another process implements it. Its thread can wait for a reply of the back
    /// end, and ends when this is dropped.
    back_end: Option<Arc<VhostUser>>,
}

impl Removal {
    /// Completes the removal. This method waits for the writes to the overlays and for the host,
    /// but the guest can run in the meantime. `parts` is the machine, unless it no longer exists.
    ///
    /// Transfers of other devices to or from the image of a pmem device may continue, and keep it
    /// mapped until their end. The thread of a vhost-user device ends after the current exchange
    /// with its back end, which has a time limit.
    pub(crate) fn finish(mut self, parts: Option<&Parts>) -> Vec<MachineError> {
        for device in &mut self.devices {
            // Without a machine, the drop of a device releases it.
            if let (Some(device), Some(parts)) = (device.host_device.take(), parts) {
                parts.board.release_host_device(device);
            }
            drop(device.back_end.take());
            if let (Some(image), Some(parts)) = (device.image.take(), parts) {
                parts.release_image(&image);
            }
        }
        self.last_writes.map_or_default(LastWrites::finish)
    }
}

impl Parts {
    /// Removes devices, the last ones first. The vCPUs must be paused. A device that does not
    /// complete its requests stays, as does one that is not removable.
    ///
    /// The guest can run before the end of the removal. The writes to the overlays begin here,
    /// because the machine may no longer exist after an attempt to resume it.
    pub(crate) fn unplug(&mut self, mut devices: Vec<SlotDevice>) -> Removal {
        devices.retain(|device| self.positions().device_at(*device).is_some());
        let deadline = self.board.begin_unplug(&devices);
        let removed = devices.into_iter().filter_map(|device| {
            let removable = self.positions().device_at(device)?;
            let position = match device {
                SlotDevice::Virtio(position) => position,
                SlotDevice::Host(index) => {
                    let host_device = self.board.unplug_host_device(index);
                    let removed = self.forget(removable);
                    return Some(RemovedDevice {
                        host_device,
                        ..removed
                    });
                }
            };
            if let Err(error) = self.board.unplug(position, deadline) {
                let error = self.with_name(error);
                log::warn!("a device that the guest has ejected stays: {error}");
                return None;
            }
            Some(self.forget(removable))
        });
        let mut devices: Vec<_> = removed.collect();
        if self.is_restoring() {
            // KVM later waits for the running vCPUs, which can wait for missing memory.
            let images = devices.iter_mut().filter_map(|device| device.image.take());
            images.for_each(|image| self.release_image(&image));
        }
        let disks = devices.iter().filter_map(|device| device.disk.as_ref());
        let writers = disks.map(|(disk, spec)| (disk.disk_writer(), spec.clone()));
        let (writers, disks): (Vec<_>, Vec<_>) =
            writers.filter(|(writer, _)| writer.has_changes()).unzip();
        let last_writes = (!writers.is_empty()).then(|| LastWrites {
            disks,
            end: self.loader.write_disks(writers),
        });
        Removal {
            devices,
            last_writes,
        }
    }

    /// Removes the devices that the guest has ejected or was to release, before a reset. The next
    /// guest does not detect them.
    pub(in crate::machine) fn remove_leaving(&mut self) {
        self.unplug_before_reset(self.board.leaving());
        self.ejected_disks = EjectedDisks::default();
    }

    /// Removes these devices during a reset. The VM asks for the lost writes later.
    pub(in crate::machine) fn unplug_before_reset(&mut self, devices: Vec<SlotDevice>) {
        let errors = self.unplug(devices).finish(Some(self));
        self.lost_writes.extend(errors);
    }

    /// Returns the errors of the overlays that lack the last writes, for the disks that were
    /// removed in a reset since the last call.
    pub(crate) fn take_lost_writes(&mut self) -> Vec<MachineError> {
        mem::take(&mut self.lost_writes)
    }

    /// Removes a device from the spec, and releases its host resources. The files of a disk remain
    /// open until the returned value is dropped.
    fn forget(&mut self, device: RemovableDevice) -> RemovedDevice {
        let mut disk = None;
        let mut image = None;
        let mut back_end = None;
        let RemovableDevice { kind, index } = device;
        match kind {
            DeviceKind::Disk => {
                let spec = self.spec.disks.remove(index);
                disk = Some((self.io_devices.disks.remove(index), spec));
                if index < self.earlier_disk_changes.len() {
                    self.earlier_disk_changes.remove(index);
                }
            }
            DeviceKind::Network => {
                let card = self.spec.networks.remove(index);
                drop(self.io_devices.networks.remove(index));
                let id = card.id.unwrap_or_default();
                self.host_rules.remove(&id);
                self.addresses.remove(&id);
            }
            DeviceKind::Share => {
                self.spec.shares.remove(index);
                // The file server exits when its connection is closed.
                drop(self.io_devices.shares.remove(index));
            }
            DeviceKind::VhostUser => {
                self.spec.vhost_user.remove(index);
                back_end = Some(self.io_devices.back_ends.remove(index));
            }
            DeviceKind::Pmem => {
                self.spec.pmem.remove(index);
                drop(self.io_devices.pmem.remove(index));
                image = self.detach_image(index);
            }
            DeviceKind::Host => {
                self.spec.host_devices.remove(index);
            }
        }
        RemovedDevice {
            disk,
            host_device: None,
            image,
            back_end,
        }
    }
}
