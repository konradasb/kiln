//! The IDs of new devices whose user has not chosen one.

use kiln_spec::VmSpec;

/// Assigns the first free ID, such as `disk1`, to each new device without one. `existing` is the
/// spec of the VM.
pub(super) fn name_new_devices(new: &mut VmSpec, existing: &VmSpec) {
    let ids = |spec: &VmSpec| {
        let disks = spec.disks.iter().filter_map(|disk| disk.id.clone());
        let networks = spec.networks.iter().filter_map(|card| card.id.clone());
        let hosts = spec.host_devices.iter();
        let hosts = hosts.filter_map(|device| device.id.clone());
        let shares = spec.shares.iter().filter_map(|share| share.tag.clone());
        let vhost_user = spec.vhost_user.iter();
        let vhost_user = vhost_user.filter_map(|device| device.id.clone());
        let pmem = spec.pmem.iter().filter_map(|device| device.id.clone());
        let named = disks.chain(networks).chain(shares).chain(vhost_user);
        named.chain(pmem).chain(hosts).collect::<Vec<_>>()
    };
    let mut used = [ids(existing), ids(new)].concat();
    let mut free = |prefix: &str| {
        let mut candidates = (0_u32..).map(|number| format!("{prefix}{number}"));
        let id = candidates.find(|candidate| !used.contains(candidate));
        used.extend(id.clone());
        id
    };
    for disk in new.disks.iter_mut().filter(|disk| disk.id.is_none()) {
        disk.id = free("disk");
    }
    for card in new.networks.iter_mut().filter(|card| card.id.is_none()) {
        card.id = free("net");
    }
    for share in new.shares.iter_mut().filter(|share| share.tag.is_none()) {
        share.tag = free("share");
    }
    let devices = new.vhost_user.iter_mut();
    for device in devices.filter(|device| device.id.is_none()) {
        device.id = free("vhost");
    }
    for device in new.pmem.iter_mut().filter(|device| device.id.is_none()) {
        device.id = free("pmem");
    }
    let devices = new.host_devices.iter_mut();
    for device in devices.filter(|device| device.id.is_none()) {
        device.id = free("host");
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
