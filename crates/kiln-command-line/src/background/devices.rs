//! Devices that are added to a background VM or removed from it.
//!
//! The recorded spec, from which a stopped VM starts again, follows these changes. The guest can
//! also release a device by itself, so the devices that the process no longer reports are removed
//! from the recorded spec before each use. The process is untrusted, but it can only take devices
//! away in this manner, and never add one.

mod new_ids;

use std::collections::BTreeSet;

use kiln_api::Vm;
use kiln_sdk::Error as ClientError;
use kiln_sdk::device_files::{
    OpenDisk, open_disk, open_host_device, open_pmem, open_share, open_vhost_user,
    remove_empty_overlay, with_files,
};
use kiln_sdk::fork_files::open_vhost;
use kiln_spec::{
    DiskSpec, HostDeviceSpec, NetworkBackend, NetworkSpec, PmemSpec, ShareSpec, VhostUserSpec,
    VmSpec,
};

use kiln_units::MacAddress;

use self::new_ids::name_new_devices;
use super::BackgroundVm;
use super::kill_points::{KillPoint, reach};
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
        // Without a record, the VM would lose the devices at its next start. This check precedes
        // the creation of their networks and overlays.
        self.directory.check_writable(&self.recorded()?)?;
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
            add_each(card.id.clone(), &|| self.add_network(&card))?;
        }
        for share in new.shares {
            add_each(share.tag.clone(), &|| self.add_share(&share))?;
        }
        for device in new.vhost_user {
            add_each(device.id.clone(), &|| self.add_vhost_user(&device))?;
        }
        for device in new.pmem {
            add_each(device.id.clone(), &|| self.add_pmem(&device))?;
        }
        for device in new.host_devices {
            add_each(device.id.clone(), &|| self.add_host_device(&device))?;
        }
        Ok(())
    }

    /// Adds a disk with an ID.
    fn add_disk(&self, disk: DiskSpec) -> Result<(), Failure> {
        let OpenDisk {
            request,
            new_overlay,
        } = open_disk(disk)?;
        let recorded = request.disk.clone();
        let added = self.add(
            |spec| replace(&mut spec.disks, recorded.clone(), |disk| &disk.id),
            || self.client.add_disk(request),
        );
        if let (Err(error), Some(path)) = (&added, new_overlay)
            && error.leaves_files_unused
            && let Err(error) = remove_empty_overlay(&path)
        {
            log::warn!("cannot remove {}: {error}", path.display());
        }
        Ok(added?)
    }

    /// Adds a network card with an ID, and creates its network.
    fn add_network(&self, card: &NetworkSpec) -> Result<(), Failure> {
        let id = card.id.as_deref().unwrap_or_default();
        let files = match (card.backend, &card.tap) {
            (NetworkBackend::User, _) => open_user_network(id, card)?,
            (NetworkBackend::Tap, Some(tap)) => {
                let mut files = open_tap(id, tap, card.queues)?;
                if card.vhost {
                    files.vhost = open_vhost(card.queues)?;
                }
                files
            }
            _ => create_network(id, card)?,
        };
        Ok(self.add(
            |spec| replace(&mut spec.networks, card.clone(), |card| &card.id),
            || self.client.add_network(with_files(card.clone(), files)),
        )?)
    }

    /// Adds a shared directory with a tag.
    fn add_share(&self, share: &ShareSpec) -> Result<(), Failure> {
        let request = open_share(share.clone())?;
        Ok(self.add(
            |spec| replace(&mut spec.shares, share.clone(), |share| &share.tag),
            || self.client.add_share(request),
        )?)
    }

    /// Adds a vhost-user device with an ID.
    fn add_vhost_user(&self, device: &VhostUserSpec) -> Result<(), Failure> {
        let request = open_vhost_user(device.clone())?;
        Ok(self.add(
            |spec| replace(&mut spec.vhost_user, device.clone(), |device| &device.id),
            || self.client.add_vhost_user(request),
        )?)
    }

    /// Adds a pmem device with an ID.
    fn add_pmem(&self, device: &PmemSpec) -> Result<(), Failure> {
        let request = open_pmem(device.clone())?;
        Ok(self.add(
            |spec| replace(&mut spec.pmem, device.clone(), |device| &device.id),
            || self.client.add_pmem(request),
        )?)
    }

    /// Adds a PCI device of the host with an ID.
    fn add_host_device(&self, device: &HostDeviceSpec) -> Result<(), Failure> {
        let request = open_host_device(device.clone())?;
        Ok(self.add(
            |spec| replace(&mut spec.host_devices, device.clone(), |device| &device.id),
            || self.client.add_host_device(request),
        )?)
    }

    /// Records a device, and sends the request for it afterwards. If this command is killed in
    /// between, the process does not report the device, and the next command removes it from the
    /// record. In the reverse order, the VM would lose the device at its next start.
    ///
    /// `record` inserts the device into a spec, and returns whether its ID was free there.
    fn add(
        &self,
        record: impl Fn(&mut VmSpec) -> bool,
        request: impl FnOnce() -> Result<Vm, ClientError>,
    ) -> Result<(), NotAdded> {
        let before = self.recorded()?;
        let mut recorded = before.clone();
        // The VM refuses a device whose ID another one has, which therefore stays in the record.
        let is_new = record(&mut recorded.spec);
        if is_new {
            self.directory.write_vm(&recorded)?;
        } else {
            self.directory.check_writable(&recorded)?;
        }
        reach(KillPoint::DeviceRecorded);
        match request() {
            Ok(now) => {
                reach(KillPoint::DeviceAdded);
                if take_addresses(&mut recorded.spec, &now.spec) || !is_new {
                    self.directory.write_vm(&recorded)?;
                }
                Ok(())
            }
            Err(error) => {
                let leaves_files_unused = leaves_files_unused(&error);
                // After any other error, the VM may have the device.
                if is_new
                    && leaves_files_unused
                    && let Err(failure) = self.directory.write_vm(&before)
                {
                    log::warn!(
                        "the record of the VM has the device that was not added: {}",
                        failure.detail
                    );
                }
                Err(NotAdded {
                    failure: self.client.failure(error),
                    leaves_files_unused,
                })
            }
        }
    }

    /// Returns the recorded VM, without the devices that the guest has released since.
    pub(super) fn recorded(&self) -> Result<Vm, Failure> {
        self.check_that_it_has_arrived()?;
        let mut recorded = self.directory.read_vm()?;
        if recorded.spec.lifecycle.hotplug
            && let Ok(now) = self.client.vm(super::PATIENCE)
        {
            remove_released(&mut recorded.spec, &now.spec);
            take_addresses(&mut recorded.spec, &now.spec);
        }
        Ok(recorded)
    }

    /// Records the current devices of the VM.
    pub(crate) fn record_devices(&self) -> Result<(), Failure> {
        let _change = self.begin_change()?;
        self.directory.write_vm(&self.recorded()?)
    }
}

/// A device that the VM does not have, or may not have.
struct NotAdded {
    /// The reason.
    failure: Failure,
    /// Whether the VM certainly does not use the files of the device.
    leaves_files_unused: bool,
}

impl From<Failure> for NotAdded {
    /// Converts a failure from before the request.
    fn from(failure: Failure) -> Self {
        Self {
            failure,
            leaves_files_unused: true,
        }
    }
}

impl From<NotAdded> for Failure {
    fn from(error: NotAdded) -> Self {
        error.failure
    }
}

/// Adds a device to a list, in place of another one with the same ID. Returns whether there was no
/// such device.
fn replace<T>(devices: &mut Vec<T>, new: T, id_of: fn(&T) -> &Option<String>) -> bool {
    let count = devices.len();
    devices.retain(|other| id_of(other) != id_of(&new));
    let is_new = devices.len() == count;
    devices.push(new);
    is_new
}

/// Takes the addresses of network cards that the VM has generated, which the cards keep at the next
/// start. An address causes no action on the host. Returns whether the recorded spec has changed.
fn take_addresses(recorded: &mut VmSpec, now: &VmSpec) -> bool {
    let mut has_changed = false;
    let mut take = |mac: &mut Option<MacAddress>, now: Option<MacAddress>| {
        if mac.is_none() && now.is_some() {
            *mac = now;
            has_changed = true;
        }
    };
    for card in &mut recorded.networks {
        let now = now.networks.iter().find(|now| now.id == card.id);
        take(&mut card.mac, now.and_then(|now| now.mac));
    }
    for device in &mut recorded.vhost_user {
        let now = now.vhost_user.iter().find(|now| now.id == device.id);
        take(&mut device.mac, now.and_then(|now| now.mac));
    }
    has_changed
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
