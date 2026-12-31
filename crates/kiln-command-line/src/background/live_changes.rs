//! Changes of the settings of a background VM.
//!
//! The recorded spec, from which a stopped VM starts again and which the children of a fork
//! inherit, follows these changes. Otherwise, a guest would regain a network that it has lost. The
//! record takes the values of the request and not those of the process, which is untrusted.

use kiln_api::{DiskUpdate, LifecycleUpdate, NetworkUpdate, PmemUpdate, SerialUpdate, UpdateVm};
use kiln_spec::{BalloonOverrides, DeadlineSpec, RateLimitSpec, VmSpec};

use super::BackgroundVm;
use crate::failure::Failure;

impl BackgroundVm {
    /// Changes the settings of the VM.
    pub(crate) fn update(&self, update: UpdateVm) -> Result<(), Failure> {
        let _change = self.begin_change()?;
        let mut recorded = self.recorded()?;
        // Without a record of the change, the next start would undo it.
        self.directory.check_writable(&recorded)?;
        self.client.update(&update)?;
        apply(update, &mut recorded.spec);
        self.directory.write_vm(&recorded)
    }
}

/// Applies the changes that a VM has accepted to its recorded spec.
fn apply(update: UpdateVm, spec: &mut VmSpec) {
    // The destructuring makes every new field a compile error until it is handled.
    let UpdateVm {
        cpu,
        // The size in the recorded spec is the one at the next boot, below which the guest cannot
        // shrink.
        memory: _,
        balloon,
        disks,
        pmem,
        networks,
        serial,
        lifecycle,
        rate_limits,
        metadata,
    } = update;
    if let Some(count) = cpu.and_then(|cpu| cpu.count) {
        spec.cpu.count = count;
    }
    if let (Some(balloon), Some(BalloonOverrides { size: Some(size) })) =
        (&mut spec.balloon, balloon)
    {
        balloon.size = size;
    }
    for disk in &mut spec.disks {
        // The size of a disk is in its files.
        let update = disk.id.as_ref().and_then(|id| disks.get(id));
        if let Some(DiskUpdate {
            size: _,
            rate_limit,
        }) = update
        {
            replace_limit(&mut disk.rate_limit, *rate_limit);
        }
    }
    for device in &mut spec.pmem {
        let update = device.id.as_ref().and_then(|id| pmem.get(id));
        if let Some(PmemUpdate { rate_limit }) = update {
            replace_limit(&mut device.rate_limit, *rate_limit);
        }
    }
    for card in &mut spec.networks {
        let update = card.id.as_ref().and_then(|id| networks.get(id));
        if let Some(NetworkUpdate {
            reach,
            receive_rate_limit,
            send_rate_limit,
        }) = update
        {
            if reach.is_some() {
                card.reach.clone_from(reach);
            }
            replace_limit(&mut card.receive_rate_limit, *receive_rate_limit);
            replace_limit(&mut card.send_rate_limit, *send_rate_limit);
        }
    }
    if let Some(SerialUpdate { rate_limit }) = serial {
        replace_limit(&mut spec.serial.rate_limit, rate_limit);
    }
    if let Some(LifecycleUpdate {
        deadline: Some(deadline),
    }) = lifecycle
    {
        spec.lifecycle.deadline = (deadline != DeadlineSpec::default()).then_some(deadline);
    }
    // A shared limit stays in the spec without a value, because devices refer to it.
    spec.rate_limits.extend(rate_limits);
    if metadata.is_some() {
        spec.metadata = metadata;
    }
}

/// Replaces a rate limit, if there is a new one. An empty limit removes it.
fn replace_limit(limit: &mut Option<RateLimitSpec>, new: Option<RateLimitSpec>) {
    if let Some(new) = new {
        *limit = (new != RateLimitSpec::default()).then_some(new);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// Returns a spec after a change, as documents.
    fn changed(spec: &Value, update: Value) -> VmSpec {
        let mut spec: VmSpec = serde_json::from_value(spec.clone()).unwrap();
        apply(serde_json::from_value(update).unwrap(), &mut spec);
        spec
    }

    #[test]
    fn the_recorded_spec_has_the_new_values() {
        let limit = |size: &str| json!({ "bandwidth": size });
        let spec = |count: u32, size: &str, reach: &str, name: &str| {
            json!({
                "boot": { "kernel": "/vmlinux" },
                "cpu": { "count": count, "max": 4 },
                "memory": { "size": "1GiB", "max": "4GiB" },
                "balloon": { "size": size },
                "disks": [
                    { "id": "disk0", "path": "/a", "rate_limit": limit(size) },
                    { "id": "disk1", "path": "/b", "rate_limit": limit("7MiB") },
                ],
                "pmem": [{ "id": "pmem0", "path": "/c", "rate_limit": { "operations": count } }],
                "networks": [{
                    "id": "net0",
                    "reach": [reach],
                    "receive_rate_limit": limit(size),
                    "send_rate_limit": limit(size),
                }],
                "serial": { "rate_limit": limit(size) },
                "lifecycle": { "deadline": { "after_ms": count, "action": "stop" } },
                "rate_limits": { "all": limit(size) },
                "metadata": { "name": name },
            })
        };
        let before = spec(1, "1MiB", "internet", "old");
        let update = json!({
            "cpu": { "count": 3 },
            "memory": { "size": "2GiB" },
            "balloon": { "size": "2MiB" },
            "disks": { "disk0": { "size": "1GiB", "rate_limit": limit("2MiB") } },
            "pmem": { "pmem0": { "rate_limit": { "operations": 3 } } },
            "networks": { "net0": {
                "reach": ["dns"],
                "receive_rate_limit": limit("2MiB"),
                "send_rate_limit": limit("2MiB"),
            } },
            "serial": { "rate_limit": limit("2MiB") },
            "lifecycle": { "deadline": { "after_ms": 3, "action": "stop" } },
            "rate_limits": { "all": limit("2MiB") },
            "metadata": { "name": "new" },
        });
        let expected = changed(&spec(3, "2MiB", "dns", "new"), json!({}));
        assert_eq!(changed(&before, update), expected);
    }

    #[test]
    fn an_empty_value_removes_the_setting() {
        let spec = json!({
            "disks": [{ "id": "disk0", "path": "/a", "rate_limit": { "operations": 1 } }],
            "networks": [{ "id": "net0", "reach": ["internet"] }],
            "lifecycle": { "deadline": { "after_ms": 1, "action": "stop" } },
        });
        let spec = changed(
            &spec,
            json!({
                "disks": { "disk0": { "rate_limit": {} } },
                "networks": { "net0": { "reach": [] } },
                "lifecycle": { "deadline": {} },
            }),
        );
        assert_eq!(spec.disks[0].rate_limit, None);
        assert_eq!(spec.networks[0].reach, Some(Vec::new()));
        assert_eq!(spec.lifecycle.deadline, None);
    }
}
