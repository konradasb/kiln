//! The devices that were added to a running VM or removed from it, for the events of the VM.

use std::collections::BTreeSet;

use kiln_spec::VmSpec;

/// The kinds of devices that can be added and removed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceKind {
    /// A disk.
    Disk,
    /// A network card.
    Network,
    /// A shared directory, whose ID is its tag.
    Share,
    /// A device that another process implements.
    VhostUser,
    /// A pmem device.
    Pmem,
    /// A PCI device of the host.
    Host,
}

/// The two directions of hotplug.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlugChange {
    /// The guest has the device now.
    Added,
    /// The guest has released the device.
    Removed,
}

/// A device that was added to a running VM, or removed from it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeviceChange {
    /// The kind of the device.
    pub kind: DeviceKind,
    /// The ID of the device.
    pub id: String,
    /// The direction.
    pub change: PlugChange,
}

impl DeviceKind {
    /// All kinds.
    const ALL: [Self; 6] = [
        Self::Disk,
        Self::Network,
        Self::Share,
        Self::VhostUser,
        Self::Pmem,
        Self::Host,
    ];

    /// Returns the IDs of the devices of this kind in a spec.
    fn ids(self, spec: &VmSpec) -> BTreeSet<&str> {
        /// Returns the IDs that `id_of` finds in a list.
        fn all<T>(devices: &[T], id_of: impl Fn(&T) -> Option<&str>) -> BTreeSet<&str> {
            devices.iter().filter_map(id_of).collect()
        }
        match self {
            Self::Disk => all(&spec.disks, |disk| disk.id.as_deref()),
            Self::Network => all(&spec.networks, |card| card.id.as_deref()),
            Self::Share => all(&spec.shares, |share| share.tag.as_deref()),
            Self::VhostUser => all(&spec.vhost_user, |device| device.id.as_deref()),
            Self::Pmem => all(&spec.pmem, |device| device.id.as_deref()),
            Self::Host => all(&spec.host_devices, |device| device.id.as_deref()),
        }
    }
}

/// Returns the differences between the devices of two specs.
pub(super) fn changes_between(before: &VmSpec, after: &VmSpec) -> Vec<DeviceChange> {
    let mut changes = Vec::new();
    for kind in DeviceKind::ALL {
        let (before, after) = (kind.ids(before), kind.ids(after));
        let mut add = |one: &BTreeSet<&str>, other: &BTreeSet<&str>, change| {
            let ids = one.difference(other).map(|&id| id.to_owned());
            changes.extend(ids.map(|id| DeviceChange { kind, id, change }));
        };
        add(&before, &after, PlugChange::Removed);
        add(&after, &before, PlugChange::Added);
    }
    changes
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn removed_devices_precede_added_ones() {
        let spec = |device: &str| {
            let spec = json!({
                "boot": { "kernel": "/k" },
                "vhost_user": [{ "id": device, "type": "block", "socket": "/s" }],
                "pmem": [{ "id": "same", "path": "/p" }],
            });
            serde_json::from_value::<VmSpec>(spec).unwrap()
        };
        let change = |id: &str, change| DeviceChange {
            kind: DeviceKind::VhostUser,
            id: id.to_owned(),
            change,
        };
        let expected = [
            change("old", PlugChange::Removed),
            change("new", PlugChange::Added),
        ];
        assert_eq!(changes_between(&spec("old"), &spec("new")), expected);
    }
}
