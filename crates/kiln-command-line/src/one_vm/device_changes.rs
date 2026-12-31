//! Devices that a client adds to a running VM or removes from it.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::sync::Arc;

use kiln_api::{
    AddDisk, AddHostDevice, AddNetwork, AddPmem, AddShare, AddVhostUser, Change, Creation,
    NewNetwork, OverlayFiles, Problem, UseMergedLayer,
};
use kiln_spec::VmSpec;
use kiln_vfio_files::HostDeviceFiles;
use kiln_vmm::{
    BackEndFiles, DeviceChange, DeviceKind, DiskFiles, HotplugError, MergedLayer, PlugChange, Vm,
};

use super::OneVm;
use super::documents::document;
use super::forking::network;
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
        if let Some(existing) = self.existing(name, |spec| spec.disks.contains(&disk))? {
            return Ok(existing);
        }
        let overlay = overlay.map(
            |OverlayFiles { writable, readable }| kiln_vmm::OverlayFiles { writable, readable },
        );
        let files = DiskFiles {
            image,
            server_directory,
            overlay,
        };
        self.add(name, |vm| vm.add_disk(disk, files))
    }

    /// Starts to merge the layers of a disk that the spec of the VM does not contain. The VM must
    /// exist.
    pub(super) fn begin_layer_merge(
        &mut self,
        name: &str,
        id: &str,
        merged: File,
    ) -> Result<(), Box<Problem>> {
        self.operate(name, |vm| vm.merge_unlisted_layers(id, merged))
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
        let is_present = |spec: &VmSpec| {
            spec.networks.iter().any(|other| {
                // The VM has generated the MAC address if the client did not choose one.
                let mut wanted = card.clone();
                wanted.mac = wanted.mac.or(other.mac);
                *other == wanted
            })
        };
        if let Some(existing) = self.existing(name, is_present)? {
            return Ok(existing);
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
        let network = network.map_err(|detail| Problem::invalid_value("/network", detail))?;
        self.add(name, |vm| vm.add_network(card, network))
    }

    /// Adds a shared directory to the VM, which must exist.
    pub(super) fn add_new_share(
        &mut self,
        name: &str,
        new: AddShare<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        let AddShare { share, directory } = new;
        if let Some(existing) = self.existing(name, |spec| spec.shares.contains(&share))? {
            return Ok(existing);
        }
        self.add(name, |vm| vm.add_share(share, &directory))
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
        let is_present = |spec: &VmSpec| {
            spec.vhost_user.iter().any(|other| {
                // The VM has generated the MAC address if the client did not choose one.
                let mut wanted = vhost_user.clone();
                wanted.mac = wanted.mac.or(other.mac);
                *other == wanted
            })
        };
        if let Some(existing) = self.existing(name, is_present)? {
            return Ok(existing);
        }
        let files = BackEndFiles {
            connection,
            directory,
        };
        self.add(name, |vm| vm.add_vhost_user(vhost_user, files))
    }

    /// Adds a pmem device to the VM, which must exist.
    pub(super) fn add_new_pmem(
        &mut self,
        name: &str,
        new: AddPmem<OwnedFd>,
    ) -> Result<Creation, Box<Problem>> {
        let AddPmem { pmem, image } = new;
        if let Some(existing) = self.existing(name, |spec| spec.pmem.contains(&pmem))? {
            return Ok(existing);
        }
        self.add(name, |vm| vm.add_pmem(pmem, image))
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
        if let Some(existing) =
            self.existing(name, |spec| spec.host_devices.contains(&host_device))?
        {
            return Ok(existing);
        }
        let files = HostDeviceFiles {
            address: host_device.address,
            device: Arc::new(device.into()),
            memory: Arc::new(memory.into()),
            group,
        };
        self.add(name, |vm| vm.add_host_device(host_device, files))
    }

    /// Returns the response to the repeated request for a device that the VM already has.
    fn existing(
        &self,
        name: &str,
        is_present: impl FnOnce(&VmSpec) -> bool,
    ) -> Result<Option<Creation>, Box<Problem>> {
        let vm = self.named(name)?;
        Ok(is_present(vm.spec()).then(|| Creation::Existing(document(vm))))
    }

    /// Adds a new device to the VM.
    fn add(
        &mut self,
        name: &str,
        plug: impl FnOnce(&mut Vm) -> Result<(), HotplugError>,
    ) -> Result<Creation, Box<Problem>> {
        self.operate(name, plug)?;
        self.named(name).map(document).map(Creation::New)
    }

    /// Requests that the guest releases a device.
    pub(super) fn request_removal(
        &mut self,
        name: &str,
        kind: DeviceKind,
        id: &str,
    ) -> Result<kiln_api::Vm, Box<Problem>> {
        self.operate(name, |vm| vm.request_removal(kind, id))?;
        self.named(name).map(document)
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
