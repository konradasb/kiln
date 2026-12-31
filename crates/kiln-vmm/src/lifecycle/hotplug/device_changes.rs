//! The devices that were added to a running VM or removed from it, for the events of the VM.

use std::collections::BTreeSet;

use kiln_spec::VmSpec;

use crate::DeviceKind;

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

/// Returns the differences between the devices of two specs.
pub(super) fn changes_between(before: &VmSpec, after: &VmSpec) -> Vec<DeviceChange> {
    let mut changes = Vec::new();
    for kind in DeviceKind::ALL {
        let [before, after] =
            [before, after].map(|spec| kind.ids(spec).into_iter().flatten().collect());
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
