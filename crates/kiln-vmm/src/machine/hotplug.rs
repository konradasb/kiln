//! Disks, network cards, shared directories, vhost-user devices, pmem devices and PCI devices of
//! the host that are added to a machine or removed from it.
//!
//! The machine creates a device before it pauses the guest, and connects it during the pause. It
//! writes the overlay of a disk before the removal, and removes a device during a pause.
//! Afterwards, it completes the last writes to the overlay, releases the image of a pmem device,
//! disconnects the back end of a vhost-user device, and returns a PCI device to the host.

use std::num::NonZeroUsize;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::{io, mem};

use kiln_block::Block;
use kiln_memory::AttachedFile;
use kiln_spec::{DiskSpec, HostDeviceSpec, NetworkSpec, ShareSpec, VmSpec};
use kiln_vfio_files::HostDeviceFiles;
use kiln_vhost_user::VhostUser;

use super::board::{RestingDevice, SlotDevice, SlotlessDevice};
use super::disk_files::{DiskFiles, disk_in_files};
use super::host_files::OpenNetwork;
use super::loader::EndOfWrites;
use super::parts::last_writes_lost;
use super::shares::start_added_server;
use super::virtio_devices::{DeviceAssembly, VirtioDevices};
use super::{ChildNetwork, MachineError, Parts};

mod ejected_disks;
mod pmem_devices;
mod vhost_user_devices;

pub(super) use ejected_disks::EjectedDisks;
pub use vhost_user_devices::BackEndFiles;

/// A device that is not connected to the guest yet.
#[must_use = "the guest does not have the device"]
pub(crate) struct UnpluggedDevice {
    /// The device and its host resources.
    devices: VirtioDevices,
    /// The spec of the machine with the device.
    spec: VmSpec,
    /// The position of the device in the order of the spec.
    position: usize,
    /// The image of a pmem device, which the guest can access already.
    image: Option<AttachedFile>,
}

/// A PCI device of the host that is not connected to the guest yet.
#[must_use = "the guest does not have the device"]
pub(crate) struct UnpluggedHostDevice {
    /// The device.
    device: SlotlessDevice,
    /// The spec of the machine with the device.
    spec: VmSpec,
}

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

/// A device that can be removed.
#[derive(Clone, Copy, Debug)]
enum RemovableDevice {
    /// The disk with this index.
    Disk(usize),
    /// The network card with this index.
    Network(usize),
    /// The shared directory with this index.
    Share(usize),
    /// The vhost-user device with this index.
    VhostUser(usize),
    /// The pmem device with this index.
    Pmem(usize),
    /// The PCI device of the host with this index.
    Host(usize),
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
    /// Creates a disk from open files. `spec` is the spec of the machine without the disk.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot provide the resources of the device.
    pub(crate) fn create_disk(
        &mut self,
        mut spec: VmSpec,
        disk: DiskSpec,
        files: DiskFiles,
    ) -> Result<UnpluggedDevice, MachineError> {
        let position = spec.disks.len();
        let files = disk_in_files(&disk, files)?;
        let devices = self.create(|assembly| assembly.add_disk(&disk, files))?;
        spec.disks.push(disk);
        Ok(UnpluggedDevice {
            devices,
            spec,
            position,
            image: None,
        })
    }

    /// Creates a network card for an open network. `spec` is the spec of the machine without the
    /// card.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot provide the resources of the device.
    pub(crate) fn create_network(
        &mut self,
        mut spec: VmSpec,
        mut card: NetworkSpec,
        network: ChildNetwork,
    ) -> Result<UnpluggedDevice, MachineError> {
        let position = spec.disks.len().saturating_add(spec.networks.len());
        let mut network: OpenNetwork = network.open(&mut card);
        let connected = network.connect_to_vhost();
        connected.map_err(|source| MachineError::Vhost {
            id: card.id.clone().unwrap_or_default(),
            source,
        })?;
        if spec.position_of_addressed_network().is_some() {
            network.lease = None;
        }
        let devices = self.create(|assembly| assembly.add_network(&mut card, network))?;
        spec.networks.push(card);
        Ok(UnpluggedDevice {
            devices,
            spec,
            position,
            image: None,
        })
    }

    /// Starts a file server for an open directory, and creates the device for the directory. `spec`
    /// is the spec of the machine without the directory.
    ///
    /// # Errors
    ///
    /// Fails if the client has opened the directory for another access than that in the spec, or if
    /// the host cannot provide the resources of the device.
    pub(crate) fn create_share(
        &mut self,
        mut spec: VmSpec,
        share: ShareSpec,
        directory: &OwnedFd,
    ) -> Result<UnpluggedDevice, MachineError> {
        let starter = self.io_devices.starter.as_ref();
        let starter = starter.ok_or(MachineError::NotHotpluggable)?;
        let server = start_added_server(&share, directory, starter)?;
        let position = self.first_share().saturating_add(spec.shares.len());
        let devices = self.create(|assembly| assembly.add_share(&share, server))?;
        spec.shares.push(share);
        Ok(UnpluggedDevice {
            devices,
            spec,
            position,
            image: None,
        })
    }

    /// Takes control of a PCI device of the host, and gives it access to the guest memory. `spec`
    /// is the spec of the machine without the device. The first device requires that all of the
    /// memory is allocated, while the guest may run.
    ///
    /// # Errors
    ///
    /// Fails if the device cannot be passed through, if the host has too little memory, or if this
    /// process may not lock as much.
    pub(crate) fn take_host_device(
        &self,
        mut spec: VmSpec,
        device: HostDeviceSpec,
        files: HostDeviceFiles,
    ) -> Result<UnpluggedHostDevice, MachineError> {
        // The boot images can replace pages of the guest until they are loaded.
        self.loader.wait_until_idle()?;
        if spec.host_devices.is_empty() {
            // Several threads are faster than the kernel. This also loads the missing pages of a
            // restored guest. A confined thread cannot read the number of available CPUs.
            let vcpu_count = usize::try_from(spec.cpu.count).ok();
            let threads = vcpu_count.and_then(NonZeroUsize::new);
            let threads = threads.unwrap_or(NonZeroUsize::MIN);
            self.board.memory().allocate_all(threads)?;
        }
        let taken = self.board.take_host_device(files)?;
        spec.host_devices.push(device);
        Ok(UnpluggedHostDevice {
            device: taken,
            spec,
        })
    }

    /// Connects a PCI device of the host to the guest. The vCPUs must be paused.
    ///
    /// # Errors
    ///
    /// Fails if there is no free slot, or if the device cannot be passed through. The host has the
    /// device again then.
    pub(crate) fn plug_host_device(
        &mut self,
        new: UnpluggedHostDevice,
    ) -> Result<(), MachineError> {
        self.board.plug_host_device(new.device)?;
        self.spec = new.spec;
        Ok(())
    }

    /// Connects a new device to the guest. The vCPUs must be paused.
    ///
    /// # Errors
    ///
    /// Fails without any change if there is no free slot, or if the host cannot connect the
    /// interrupts.
    pub(crate) fn plug(&mut self, new: UnpluggedDevice) -> Result<(), MachineError> {
        let UnpluggedDevice {
            devices,
            spec,
            position,
            image,
        } = new;
        for new in devices.devices {
            let plugged = self.board.plug(position, new.device);
            plugged.inspect_err(|_| image.iter().for_each(|image| self.release_image(image)))?;
        }
        if !devices.io_devices.disks.is_empty() && !self.earlier_disk_changes.is_empty() {
            // All data of a new disk counts as changed.
            self.earlier_disk_changes.push(None);
        }
        self.io_devices.disks.extend(devices.io_devices.disks);
        self.io_devices.networks.extend(devices.io_devices.networks);
        self.io_devices.shares.extend(devices.io_devices.shares);
        let back_ends = devices.io_devices.back_ends;
        self.io_devices.back_ends.extend(back_ends);
        self.io_devices.pmem.extend(devices.io_devices.pmem);
        // The host kernel and new back ends do not report their writes to an active log.
        if self.changes.is_some()
            && let Err(error) = self.io_devices.begin_write_logs(&spec)
        {
            log::warn!("the changes since the last snapshot are no longer known: {error}");
            self.changes = None;
            self.end_write_log();
        }
        self.host_rules.extend(devices.host_rules);
        self.addresses.extend(devices.addresses);
        self.spec = spec;
        Ok(())
    }

    /// Requests the guest to release a disk.
    pub(crate) fn request_disk_removal(&self, index: usize) -> Result<(), MachineError> {
        self.board.request_removal(SlotDevice::Virtio(index))
    }

    /// Requests the guest to release a network card.
    pub(crate) fn request_network_removal(&self, index: usize) -> Result<(), MachineError> {
        let position = self.spec.disks.len().saturating_add(index);
        self.board.request_removal(SlotDevice::Virtio(position))
    }

    /// Requests the guest to release a shared directory.
    pub(crate) fn request_share_removal(&self, index: usize) -> Result<(), MachineError> {
        let position = self.first_share().saturating_add(index);
        self.board.request_removal(SlotDevice::Virtio(position))
    }

    /// Requests the guest to release a PCI device of the host.
    pub(crate) fn request_host_device_removal(&self, index: usize) -> Result<(), MachineError> {
        self.board.request_removal(SlotDevice::Host(index))
    }

    /// Removes devices, the last ones first. The vCPUs must be paused. A device that does not
    /// complete its requests stays, as does one that is not removable.
    ///
    /// The guest can run before the end of the removal. The writes to the overlays begin here,
    /// because the machine may no longer exist after an attempt to resume it.
    pub(crate) fn unplug(&mut self, mut devices: Vec<SlotDevice>) -> Removal {
        devices.retain(|device| self.removable_device(*device).is_some());
        let deadline = self.board.begin_unplug(&devices);
        let removed = devices.into_iter().filter_map(|device| {
            let removable = self.removable_device(device)?;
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
        let devices: Vec<_> = removed.collect();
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
    pub(super) fn remove_leaving(&mut self) {
        self.unplug_before_reset(self.board.leaving());
        self.ejected_disks = EjectedDisks::default();
    }

    /// Removes these devices during a reset. The VM asks for the lost writes later.
    pub(super) fn unplug_before_reset(&mut self, devices: Vec<SlotDevice>) {
        let errors = self.unplug(devices).finish(Some(self));
        self.lost_writes.extend(errors);
    }

    /// Returns the errors of the overlays that lack the last writes, for the disks that were
    /// removed in a reset since the last call.
    pub(crate) fn take_lost_writes(&mut self) -> Vec<MachineError> {
        mem::take(&mut self.lost_writes)
    }

    /// Creates devices with `add`.
    fn create(
        &mut self,
        add: impl FnOnce(&mut DeviceAssembly<'_>) -> Result<(), MachineError>,
    ) -> Result<VirtioDevices, MachineError> {
        let mut assembly = DeviceAssembly::new(
            &self.spec,
            &self.board,
            &self.sender,
            mem::take(&mut self.workers),
            mem::take(&mut self.io_devices.limiters),
            Arc::clone(&self.io_devices.rings),
        );
        let result = add(&mut assembly);
        let mut devices = assembly.finish();
        self.workers = mem::take(&mut devices.workers);
        self.io_devices.limiters = mem::take(&mut devices.io_devices.limiters);
        result.map(|()| devices)
    }

    /// Brings all virtio devices to rest, like [`Board::rest`](super::board::Board::rest).
    pub(super) fn rest_devices(&mut self) -> Result<Vec<RestingDevice>, MachineError> {
        self.board.rest().map_err(|error| self.with_name(error))
    }

    /// Adds the name of the device to the error of the board for a device that does not complete
    /// its requests.
    pub(super) fn with_name(&self, error: MachineError) -> MachineError {
        match error {
            MachineError::DeviceStuck { slot, device: None } => {
                let position = self.board.position_in_slot(slot);
                let device = position.and_then(|position| self.name_of(position));
                MachineError::DeviceStuck { slot, device }
            }
            error => error,
        }
    }

    /// Returns the kind and the ID of the virtio device at a position, if the spec contains it.
    fn name_of(&self, position: usize) -> Option<String> {
        let spec = &self.spec;
        let (kind, id) = match self.removable_device(SlotDevice::Virtio(position))? {
            RemovableDevice::Disk(index) => ("disk", &spec.disks.get(index)?.id),
            RemovableDevice::Network(index) => ("network card", &spec.networks.get(index)?.id),
            RemovableDevice::Share(index) => ("shared directory", &spec.shares.get(index)?.tag),
            RemovableDevice::VhostUser(index) => {
                ("vhost-user device", &spec.vhost_user.get(index)?.id)
            }
            RemovableDevice::Pmem(index) => ("pmem device", &spec.pmem.get(index)?.id),
            RemovableDevice::Host(index) => ("host device", &spec.host_devices.get(index)?.id),
        };
        Some(format!("{kind} `{}`", id.as_deref()?))
    }

    /// Returns the kind and the index of a device, if it can be removed.
    fn removable_device(&self, device: SlotDevice) -> Option<RemovableDevice> {
        let position = match device {
            SlotDevice::Virtio(position) => position,
            SlotDevice::Host(index) => {
                let exists = index < self.spec.host_devices.len();
                return exists.then_some(RemovableDevice::Host(index));
            }
        };
        let Some(index) = position.checked_sub(self.spec.disks.len()) else {
            return Some(RemovableDevice::Disk(position));
        };
        if index < self.spec.networks.len() {
            return Some(RemovableDevice::Network(index));
        }
        if let Some(index) = position.checked_sub(self.first_pmem()) {
            return (index < self.spec.pmem.len()).then_some(RemovableDevice::Pmem(index));
        }
        if let Some(index) = position.checked_sub(self.first_vhost_user()) {
            return Some(RemovableDevice::VhostUser(index));
        }
        let index = position.checked_sub(self.first_share())?;
        (index < self.spec.shares.len()).then_some(RemovableDevice::Share(index))
    }

    /// Returns the position of the first shared directory in the order of the spec, or that of a
    /// new one. The number of devices before it depends on several settings, but only vhost-user
    /// and pmem devices follow the shared directories.
    fn first_share(&self) -> usize {
        let count = self.spec.shares.len();
        self.first_vhost_user().saturating_sub(count)
    }

    /// Removes a device from the spec, and releases its host resources. The files of a disk remain
    /// open until the returned value is dropped.
    fn forget(&mut self, device: RemovableDevice) -> RemovedDevice {
        let mut disk = None;
        let mut image = None;
        let mut back_end = None;
        match device {
            RemovableDevice::Disk(index) => {
                let spec = self.spec.disks.remove(index);
                disk = Some((self.io_devices.disks.remove(index), spec));
                if index < self.earlier_disk_changes.len() {
                    self.earlier_disk_changes.remove(index);
                }
            }
            RemovableDevice::Network(index) => {
                let card = self.spec.networks.remove(index);
                drop(self.io_devices.networks.remove(index));
                let id = card.id.unwrap_or_default();
                self.host_rules.remove(&id);
                self.addresses.remove(&id);
            }
            RemovableDevice::Share(index) => {
                self.spec.shares.remove(index);
                // The file server exits when its connection is closed.
                drop(self.io_devices.shares.remove(index));
            }
            RemovableDevice::VhostUser(index) => {
                self.spec.vhost_user.remove(index);
                back_end = Some(self.io_devices.back_ends.remove(index));
            }
            RemovableDevice::Pmem(index) => {
                self.spec.pmem.remove(index);
                drop(self.io_devices.pmem.remove(index));
                image = self.detach_image(index);
            }
            RemovableDevice::Host(index) => {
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
