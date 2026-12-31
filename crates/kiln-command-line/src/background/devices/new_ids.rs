//! The IDs of new devices whose user has not chosen one.

use kiln_spec::{DeviceKind, VmSpec};

/// Assigns the first free ID, such as `disk1`, to each new device without one. `existing` is the
/// spec of the VM.
pub(super) fn name_new_devices(new: &mut VmSpec, existing: &VmSpec) {
    let ids = |spec: &VmSpec| {
        let ids = DeviceKind::ALL.iter().flat_map(|kind| kind.ids(spec));
        ids.flatten().map(str::to_owned).collect::<Vec<_>>()
    };
    let mut used = [ids(existing), ids(new)].concat();
    for kind in DeviceKind::ALL {
        let missing = kind.ids_mut(new).into_iter().filter(|id| id.is_none());
        for id in missing {
            let mut candidates = (0_u32..).map(|number| format!("{}{number}", kind.id_prefix()));
            *id = candidates.find(|candidate| !used.contains(candidate));
            used.extend(id.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn new_devices_get_free_ids() {
        let spec = |spec: Value| VmSpec::from_value(spec).unwrap();
        let mut new = spec(json!({
            "disks": [{ "path": "/a" }, { "id": "disk2", "path": "/b" }, { "path": "/c" }],
            "networks": [{ "tap": "tap1" }],
            "shares": [{ "path": "/src" }, { "path": "/data" }],
            "vhost_user": [{ "type": "block", "socket": "/disk.sock" }],
            "pmem": [{ "path": "/tools.ext4" }],
            "host_devices": [{ "address": "0000:01:00.0" }],
        }));
        let existing = spec(json!({
            "disks": [{ "id": "disk0", "path": "/" }],
            "shares": [{ "tag": "share0", "path": "/" }],
            "pmem": [{ "id": "pmem0", "path": "/" }],
        }));
        name_new_devices(&mut new, &existing);
        let disks: Vec<_> = new.disks.iter().map(|disk| disk.id.as_deref()).collect();
        assert_eq!(disks, [Some("disk1"), Some("disk2"), Some("disk3")]);
        assert_eq!(new.networks[0].id.as_deref(), Some("net0"));
        let shares = new.shares.iter().map(|share| share.tag.as_deref());
        assert_eq!(shares.collect::<Vec<_>>(), [Some("share1"), Some("share2")]);
        assert_eq!(new.vhost_user[0].id.as_deref(), Some("vhost0"));
        assert_eq!(new.pmem[0].id.as_deref(), Some("pmem1"));
        assert_eq!(new.host_devices[0].id.as_deref(), Some("host0"));
    }
}
