//! Devices that are added to a background VM or removed from it.
//!
//! The recorded spec, from which a stopped VM starts again, follows these changes. The guest can
//! also release a device by itself, so the devices that the process no longer reports are removed
//! from the recorded spec before each use. The process is untrusted, but it can only take devices
//! away in this manner, and never add one.

mod new_ids;

use std::collections::BTreeSet;
use std::fs;

use kiln_api::Vm;
use kiln_sdk::device_files::{
    OpenDisk, open_disk, open_host_device, open_pmem, open_share, open_vhost_user, with_files,
};
use kiln_sdk::fork_files::open_vhost;
use kiln_spec::{
    DiskSpec, HostDeviceSpec, NetworkBackend, NetworkSpec, PmemSpec, ShareSpec, VhostUserSpec,
    VmSpec,
};

use self::new_ids::name_new_devices;
use super::BackgroundVm;
use super::open_networks::{create_network, open_tap, open_user_network};
use crate::failure::Failure;
use crate::vm_client::leaves_files_unused;

impl BackgroundVm {
    /// Adds the devices in `new` one after the other, and passes the ID of each to `report`. A
    /// device without an ID gets a free one.
    pub(crate) fn add_devices(
        &self,
        mut new: VmSpec,
        report: &mut dyn FnMut(&str),
    ) -> Result<(), Failure> {
        // Another command could otherwise choose the same IDs.
        let change = self.begin_change()?;
        name_new_devices(&mut new, &self.vm()?.spec);
        // After a signal, the end of the change ends this process.
        let mut add_each = |id: Option<String>, add: &dyn Fn() -> Result<(), Failure>| {
            if change.signals.are_absent() {
                add()?;
                report(&id.unwrap_or_default());
            }
            Ok::<_, Failure>(())
        };
        for disk in new.disks {
            add_each(disk.id.clone(), &|| self.add_disk(disk.clone()))?;
        }
        for card in new.networks {
            add_each(card.id.clone(), &|| self.add_network(card.clone()))?;
        }
        for share in new.shares {
            add_each(share.tag.clone(), &|| self.add_share(share.clone()))?;
        }
        for device in new.vhost_user {
            add_each(device.id.clone(), &|| self.add_vhost_user(device.clone()))?;
        }
        for device in new.pmem {
            add_each(device.id.clone(), &|| self.add_pmem(device.clone()))?;
        }
        for device in new.host_devices {
            add_each(device.id.clone(), &|| self.add_host_device(device.clone()))?;
        }
        Ok(())
    }

    /// Adds a disk with an ID.
    fn add_disk(&self, disk: DiskSpec) -> Result<(), Failure> {
        let mut recorded = self.recorded_before_addition()?;
        let OpenDisk {
            request,
            new_overlay,
        } = open_disk(disk)?;
        let disk = request.disk.clone();
        let added = self.client.add_disk(request);
        if let (Err(error), Some(path)) = (&added, new_overlay)
            && leaves_files_unused(error)
            && let Err(error) = fs::remove_file(&path)
        {
            log::warn!("cannot remove {}: {error}", path.display());
        }
        added.map_err(|error| self.client.failure(error))?;
        replace(&mut recorded.spec.disks, disk, |disk| &disk.id);
        self.directory.write_vm(&recorded)
    }

    /// Adds a network card with an ID, and creates its network.
    fn add_network(&self, mut card: NetworkSpec) -> Result<(), Failure> {
        let mut recorded = self.recorded_before_addition()?;
        let id = card.id.as_deref().unwrap_or_default();
        let files = match (card.backend, &card.tap) {
            (NetworkBackend::User, _) => open_user_network(id, &card)?,
            (NetworkBackend::Tap, Some(tap)) => {
                let mut files = open_tap(id, tap, card.queues)?;
                if card.vhost {
                    files.vhost = open_vhost(card.queues)?;
                }
                files
            }
            _ => create_network(id, &card)?,
        };
        let added = self.client.add_network(with_files(card.clone(), files));
        let now = added.map_err(|error| self.client.failure(error))?.spec;
        // The VM has generated a missing address, which the card keeps at the next start. The
        // address causes no action on the host.
        let added = now.networks.iter().find(|other| other.id == card.id);
        card.mac = card.mac.or(added.and_then(|added| added.mac));
        replace(&mut recorded.spec.networks, card, |card| &card.id);
        self.directory.write_vm(&recorded)
    }

    /// Adds a shared directory with a tag.
    fn add_share(&self, share: ShareSpec) -> Result<(), Failure> {
        let mut recorded = self.recorded_before_addition()?;
        let added = self.client.add_share(open_share(share.clone())?);
        added.map_err(|error| self.client.failure(error))?;
        replace(&mut recorded.spec.shares, share, |share| &share.tag);
        self.directory.write_vm(&recorded)
    }

    /// Adds a vhost-user device with an ID.
    fn add_vhost_user(&self, mut device: VhostUserSpec) -> Result<(), Failure> {
        let mut recorded = self.recorded_before_addition()?;
        let added = self.client.add_vhost_user(open_vhost_user(device.clone())?);
        let now = added.map_err(|error| self.client.failure(error))?.spec;
        // The address of a network card, as above.
        let added = now.vhost_user.iter().find(|other| other.id == device.id);
        device.mac = device.mac.or(added.and_then(|added| added.mac));
        replace(&mut recorded.spec.vhost_user, device, |device| &device.id);
        self.directory.write_vm(&recorded)
    }

    /// Adds a pmem device with an ID.
    fn add_pmem(&self, device: PmemSpec) -> Result<(), Failure> {
        let mut recorded = self.recorded_before_addition()?;
        let added = self.client.add_pmem(open_pmem(device.clone())?);
        added.map_err(|error| self.client.failure(error))?;
        replace(&mut recorded.spec.pmem, device, |device| &device.id);
        self.directory.write_vm(&recorded)
    }

    /// Adds a PCI device of the host with an ID.
    fn add_host_device(&self, device: HostDeviceSpec) -> Result<(), Failure> {
        let mut recorded = self.recorded_before_addition()?;
        let added = self
            .client
            .add_host_device(open_host_device(device.clone())?);
        added.map_err(|error| self.client.failure(error))?;
        replace(&mut recorded.spec.host_devices, device, |device| &device.id);
        self.directory.write_vm(&recorded)
    }

    /// Returns the recorded VM like [`Self::recorded`], after a check that a new device can be
    /// recorded. Otherwise, the VM would lose the device at its next start.
    fn recorded_before_addition(&self) -> Result<Vm, Failure> {
        let recorded = self.recorded()?;
        self.directory.check_writable(&recorded)?;
        Ok(recorded)
    }

    /// Returns the recorded VM, without the devices that the guest has released since.
    pub(super) fn recorded(&self) -> Result<Vm, Failure> {
        let mut recorded = self.directory.read_vm()?;
        if recorded.spec.lifecycle.hotplug
            && let Ok(now) = self.client.vm(super::PATIENCE)
        {
            remove_released(&mut recorded.spec, &now.spec);
        }
        Ok(recorded)
    }

    /// Records the current devices of the VM.
    pub(crate) fn record_devices(&self) -> Result<(), Failure> {
        let _change = self.begin_change()?;
        self.directory.write_vm(&self.recorded()?)
    }
}

/// Adds a device to a list, in place of another one with the same ID.
fn replace<T>(devices: &mut Vec<T>, new: T, id_of: fn(&T) -> &Option<String>) {
    devices.retain(|other| id_of(other) != id_of(&new));
    devices.push(new);
}

/// Removes the devices from a recorded spec that the VM no longer has.
fn remove_released(recorded: &mut VmSpec, now: &VmSpec) {
    keep_present(&mut recorded.disks, &now.disks, |disk| &disk.id);
    keep_present(&mut recorded.networks, &now.networks, |card| &card.id);
    keep_present(&mut recorded.shares, &now.shares, |share| &share.tag);
    keep_present(&mut recorded.vhost_user, &now.vhost_user, |device| {
        &device.id
    });
    keep_present(&mut recorded.pmem, &now.pmem, |device| &device.id);
    keep_present(&mut recorded.host_devices, &now.host_devices, |device| {
        &device.id
    });
}

/// Removes the devices from a list that are not in `now`.
fn keep_present<T>(recorded: &mut Vec<T>, now: &[T], id_of: fn(&T) -> &Option<String>) {
    let present: BTreeSet<_> = now.iter().map(id_of).collect();
    recorded.retain(|device| present.contains(id_of(device)));
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Returns a spec with disks with these IDs, and a network card, a shared directory, a
    /// vhost-user device, a pmem device and a PCI device for each.
    fn spec(ids: &[&str]) -> VmSpec {
        let disk = |id: &&str| DiskSpec {
            id: Some((*id).to_owned()),
            ..DiskSpec::new("/image")
        };
        let card = |id: &&str| NetworkSpec {
            id: Some(format!("{id}-net")),
            ..NetworkSpec::default()
        };
        let share = |id: &&str| ShareSpec {
            tag: Some(format!("{id}-share")),
            path: "/src".into(),
            read_only: false,
            extended_attributes: false,
        };
        let vhost_user = |id: &&str| {
            let id = format!("{id}-vhost");
            let device = json!({ "id": id, "type": "block", "socket": "/socket" });
            serde_json::from_value(device).unwrap()
        };
        let pmem = |id: &&str| PmemSpec {
            id: Some(format!("{id}-pmem")),
            path: "/image".into(),
            read_only: true,
            rate_limit: None,
        };
        let device = |id: &&str| HostDeviceSpec {
            id: Some(format!("{id}-host")),
            address: "0000:01:00.0".parse().unwrap(),
        };
        VmSpec {
            host_devices: ids.iter().map(device).collect(),
            disks: ids.iter().map(disk).collect(),
            networks: ids.iter().map(card).collect(),
            shares: ids.iter().map(share).collect(),
            vhost_user: ids.iter().map(vhost_user).collect(),
            pmem: ids.iter().map(pmem).collect(),
            ..VmSpec::default()
        }
    }

    #[test]
    fn a_process_can_only_take_devices_away() {
        let mut recorded = spec(&["a", "b", "c"]);
        remove_released(&mut recorded, &spec(&["c", "a", "new"]));
        assert_eq!(recorded, spec(&["a", "c"]));
    }
}
