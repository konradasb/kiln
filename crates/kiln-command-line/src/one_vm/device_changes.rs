//! Devices that a client adds to a running VM or removes from it.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::sync::Arc;

use kiln_api::{
    AddDisk, AddHostDevice, AddNetwork, AddPmem, AddShare, AddVhostUser, Change, Creation,
    NewNetwork, OverlayFiles, Problem, UseMergedLayer,
};
use kiln_vfio_files::HostDeviceFiles;
use kiln_vmm::{
    BackEndFiles, DeviceChange, DeviceKind, DiskFiles, HotplugError, MergedLayer, PlugChange, Vm,
};

use super::OneVm;
use super::documents::document;
use super::forking::{network, problem_at};
use crate::failure::Failure;

impl OneVm {
    /// Adds a disk to the VM, which must exist.
    pub(super) fn add_new_disk(
        &mut self,
        name: &str,
        new: AddDisk<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        let AddDisk {
            disk,
            image,
            server_directory,
            overlay,
        } = new;
        let mut existing = self.named(name)?.spec().disks.iter();
        if existing.any(|other| *other == disk) {
            return Ok(Creation::Existing(self.named(name).map(document)?));
        }
        let overlay = overlay.map(
            |OverlayFiles { writable, readable }| kiln_vmm::OverlayFiles { writable, readable },
        );
        let files = DiskFiles {
            image,
            server_directory,
            overlay,
        };
        self.change_devices(|vm| vm.add_disk(disk, files))?;
        self.named(name).map(document).map(Creation::New)
    }

    /// Starts to merge the layers of a disk that the spec of the VM does not contain. The VM must
    /// exist.
    pub(super) fn begin_layer_merge(
        &mut self,
        name: &str,
        id: &str,
        merged: File,
    ) -> Result<(), Box<Problem>> {
        self.named(name)?;
        self.prepare_to_run()?;
        self.take_machine_events();
        let begun = self.change(|vm| vm.merge_unlisted_layers(id, merged));
        begun.transpose().map_err(Failure::from)?;
        Ok(())
    }

    /// Replaces the lowest layers of a disk of the VM, which must exist.
    pub(super) fn replace_layers(
        &mut self,
        name: &str,
        id: &str,
        merged: UseMergedLayer<OwnedFd>,
    ) -> Result<kiln_api::Vm, Box<Problem>> {
        self.prepare_to_run()?;
        self.take_machine_events();
        let mut disks = self.named(name)?.spec().disks.iter();
        let disk = disks.find(|disk| disk.id.as_deref() == Some(id));
        if disk.is_none_or(|disk| disk.layers.first() != Some(&merged.path)) {
            let UseMergedLayer { count, path, layer } = merged;
            let file = layer.into();
            let replaced =
                self.change(|vm| vm.use_merged_layer(id, MergedLayer { count, path, file }));
            replaced.transpose().map_err(Failure::from)?;
        }
        self.named(name).map(document)
    }

    /// Adds a network card to the VM, which must exist.
    pub(super) fn add_new_network(
        &mut self,
        name: &str,
        new: AddNetwork<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        let AddNetwork {
            network: card,
            device,
            other_queues,
            mtu,
            rules,
            address,
            vhost,
        } = new;
        let mut existing = self.named(name)?.spec().networks.iter();
        let is_same = existing.any(|other| {
            // The VM has generated the MAC address if the client did not choose one.
            let mut wanted = card.clone();
            wanted.mac = wanted.mac.or(other.mac);
            *other == wanted
        });
        if is_same {
            return Ok(Creation::Existing(self.named(name).map(document)?));
        }
        let resources = NewNetwork {
            device,
            other_queues,
            mtu,
            tap: card.tap.clone(),
            rules,
            address,
            ports: card.ports.clone(),
            vhost,
        };
        let network = network(resources, card.backend);
        let network = network.map_err(|detail| problem_at("/network", &detail))?;
        self.change_devices(|vm| vm.add_network(card, network))?;
        self.named(name).map(document).map(Creation::New)
    }

    /// Adds a shared directory to the VM, which must exist.
    pub(super) fn add_new_share(
        &mut self,
        name: &str,
        new: AddShare<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        let AddShare { share, directory } = new;
        let mut existing = self.named(name)?.spec().shares.iter();
        if existing.any(|other| *other == share) {
            return Ok(Creation::Existing(self.named(name).map(document)?));
        }
        self.change_devices(|vm| vm.add_share(share, &directory))?;
        self.named(name).map(document).map(Creation::New)
    }

    /// Adds a vhost-user device to the VM, which must exist.
    pub(super) fn add_new_vhost_user(
        &mut self,
        name: &str,
        new: AddVhostUser<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        let AddVhostUser {
            vhost_user,
            connection,
            directory,
        } = new;
        let mut existing = self.named(name)?.spec().vhost_user.iter();
        let is_same = existing.any(|other| {
            // The VM has generated the MAC address if the client did not choose one.
            let mut wanted = vhost_user.clone();
            wanted.mac = wanted.mac.or(other.mac);
            *other == wanted
        });
        if is_same {
            return Ok(Creation::Existing(self.named(name).map(document)?));
        }
        let files = BackEndFiles {
            connection,
            directory,
        };
        self.change_devices(|vm| vm.add_vhost_user(vhost_user, files))?;
        self.named(name).map(document).map(Creation::New)
    }

    /// Adds a pmem device to the VM, which must exist.
    pub(super) fn add_new_pmem(
        &mut self,
        name: &str,
        new: AddPmem<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        let AddPmem { pmem, image } = new;
        if self.named(name)?.spec().pmem.contains(&pmem) {
            return Ok(Creation::Existing(self.named(name).map(document)?));
        }
        self.change_devices(|vm| vm.add_pmem(pmem, image))?;
        self.named(name).map(document).map(Creation::New)
    }

    /// Adds a PCI device of the host to the VM, which must exist.
    pub(super) fn add_new_host_device(
        &mut self,
        name: &str,
        new: AddHostDevice<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        let AddHostDevice {
            host_device,
            device,
            memory,
            group,
        } = new;
        let mut existing = self.named(name)?.spec().host_devices.iter();
        if existing.any(|other| *other == host_device) {
            return Ok(Creation::Existing(self.named(name).map(document)?));
        }
        let files = HostDeviceFiles {
            address: host_device.address,
            device: Arc::new(device.into()),
            memory: Arc::new(memory.into()),
            group,
        };
        self.change_devices(|vm| vm.add_host_device(host_device, files))?;
        self.named(name).map(document).map(Creation::New)
    }

    /// Changes the devices of the VM, after the events that are already waiting.
    pub(super) fn change_devices(
        &mut self,
        change: impl FnOnce(&mut Vm) -> Result<(), HotplugError>,
    ) -> Result<(), Box<Problem>> {
        self.prepare_to_run()?;
        self.take_machine_events();
        let changed = self.change(change).transpose();
        changed
            .map(drop)
            .map_err(|error| Failure::from(error).into())
    }
}

/// Returns the event for a device that was added or removed.
pub(super) fn event_of(change: DeviceChange) -> Change {
    let DeviceChange { kind, id, change } = change;
    match (kind, change) {
        (DeviceKind::Disk, PlugChange::Added) => Change::DiskAdded { disk: id },
        (DeviceKind::Disk, PlugChange::Removed) => Change::DiskRemoved { disk: id },
        (DeviceKind::Network, PlugChange::Added) => Change::NetworkAdded { network: id },
        (DeviceKind::Network, PlugChange::Removed) => Change::NetworkRemoved { network: id },
        (DeviceKind::Share, PlugChange::Added) => Change::ShareAdded { share: id },
        (DeviceKind::Share, PlugChange::Removed) => Change::ShareRemoved { share: id },
        (DeviceKind::VhostUser, PlugChange::Added) => Change::VhostUserAdded { vhost_user: id },
        (DeviceKind::VhostUser, PlugChange::Removed) => Change::VhostUserRemoved { vhost_user: id },
        (DeviceKind::Pmem, PlugChange::Added) => Change::PmemAdded { pmem: id },
        (DeviceKind::Pmem, PlugChange::Removed) => Change::PmemRemoved { pmem: id },
        (DeviceKind::Host, PlugChange::Added) => Change::HostDeviceAdded { host_device: id },
        (DeviceKind::Host, PlugChange::Removed) => Change::HostDeviceRemoved { host_device: id },
    }
}
