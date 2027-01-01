//! Changes of the settings of a background VM.
//!
//! The recorded spec, from which a stopped VM starts again and which the children of a fork
//! inherit, follows these changes. Otherwise, a guest would regain a network that it has lost. The
//! record takes the values of the request and not those of the process, which is untrusted.

use kiln_api::{DiskUpdate, LifecycleUpdate, NetworkUpdate, PmemUpdate, SerialUpdate, UpdateVm};
use kiln_spec::{BalloonOverrides, DeadlineSpec, RateLimitSpec, VmSpec};

use super::kill_points::{KillPoint, reach};
use super::{BackgroundVm, PATIENCE};
use crate::failure::Failure;
use crate::vm_client::is_gone;

impl BackgroundVm {
    /// Changes the settings of the VM. If a part of the changes fails, the VM keeps the others.
    pub(crate) fn update(&self, update: &UpdateVm) -> Result<(), Failure> {
        let _change = self.begin_change()?;
        let before = self.recorded()?;
        let mut requested = before.clone();
        apply(update.clone(), &mut requested.spec);
        // If this command is killed after the request, the next start must not undo the change. A
        // guest would regain a network that it has lost.
        self.directory.write_vm(&requested)?;
        reach(KillPoint::UpdateRecorded);
        let result = self.client.update(update);
        reach(KillPoint::Updated);
        let Err(failure) = result else {
            return Ok(());
        };
        let mut recorded = before;
        match self.client.vm(PATIENCE) {
            Ok(now) => keep_applied(&mut recorded.spec, requested.spec, &now.spec),
            Err(error) if is_gone(&error) => {}
            Err(error) => {
                log::warn!("the next start of the VM may complete the changes: {error}");
                return Err(failure);
            }
        }
        if let Err(error) = self.directory.write_vm(&recorded) {
            log::warn!(
                "the next start of the VM completes the changes: {}",
                error.detail
            );
        }
        Err(failure)
    }
}

/// Records those changes of a failed request that the VM reports as its current settings.
/// `requested` is the recorded spec with all changes.
fn keep_applied(recorded: &mut VmSpec, requested: VmSpec, now: &VmSpec) {
    keep_if_current(&mut recorded.cpu.count, requested.cpu.count, &now.cpu.count);
    keep_if_current(&mut recorded.balloon, requested.balloon, &now.balloon);
    for (disk, new) in recorded.disks.iter_mut().zip(requested.disks) {
        if let Some(now) = now.disks.iter().find(|now| now.id == new.id) {
            keep_if_current(&mut disk.rate_limit, new.rate_limit, &now.rate_limit);
        }
    }
    for (device, new) in recorded.pmem.iter_mut().zip(requested.pmem) {
        if let Some(now) = now.pmem.iter().find(|now| now.id == new.id) {
            keep_if_current(&mut device.rate_limit, new.rate_limit, &now.rate_limit);
        }
    }
    for (card, new) in recorded.networks.iter_mut().zip(requested.networks) {
        if let Some(now) = now.networks.iter().find(|now| now.id == new.id) {
            keep_if_current(&mut card.reach, new.reach, &now.reach);
            let (receive, send) = (&now.receive_rate_limit, &now.send_rate_limit);
            keep_if_current(
                &mut card.receive_rate_limit,
                new.receive_rate_limit,
                receive,
            );
            keep_if_current(&mut card.send_rate_limit, new.send_rate_limit, send);
        }
    }
    let serial = &mut recorded.serial.rate_limit;
    keep_if_current(serial, requested.serial.rate_limit, &now.serial.rate_limit);
    let deadline = &mut recorded.lifecycle.deadline;
    let new = requested.lifecycle.deadline;
    keep_if_current(deadline, new, &now.lifecycle.deadline);
    for (name, limit) in requested.rate_limits {
        if now.rate_limits.get(&name) == Some(&limit) {
            recorded.rate_limits.insert(name, limit);
        }
    }
    keep_if_current(&mut recorded.metadata, requested.metadata, &now.metadata);
}

/// Replaces a recorded value with the requested one, if the VM uses the requested one.
fn keep_if_current<T: PartialEq>(recorded: &mut T, requested: T, now: &T) {
    if requested == *now {
        *recorded = requested;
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

    /// Returns a spec with all settings that can change.
    fn spec(count: u32, size: &str, reach: &str, name: &str) -> Value {
        let limit = json!({ "bandwidth": size });
        json!({
            "boot": { "kernel": "/vmlinux" },
            "cpu": { "count": count, "max": 4 },
            "memory": { "size": "1GiB", "max": "4GiB" },
            "balloon": { "size": size },
            "disks": [
                { "id": "disk0", "path": "/a", "rate_limit": limit },
                { "id": "disk1", "path": "/b", "rate_limit": { "bandwidth": "7MiB" } },
            ],
            "pmem": [{ "id": "pmem0", "path": "/c", "rate_limit": { "operations": count } }],
            "networks": [{
                "id": "net0",
                "reach": [reach],
                "receive_rate_limit": limit,
                "send_rate_limit": limit,
            }],
            "serial": { "rate_limit": limit },
            "lifecycle": { "deadline": { "after_ms": count, "action": "stop" } },
            "rate_limits": { "all": limit },
            "metadata": { "name": name },
        })
    }

    #[test]
    fn a_failed_request_records_the_changes_that_the_vm_has_made() {
        let read = |spec: Value| -> VmSpec { serde_json::from_value(spec).unwrap() };
        let before = read(spec(1, "1MiB", "internet", "old"));
        let requested = read(spec(3, "2MiB", "dns", "new"));
        let recorded = |now: &VmSpec| {
            let mut recorded = before.clone();
            keep_applied(&mut recorded, requested.clone(), now);
            recorded
        };
        assert_eq!(recorded(&before), before);
        assert_eq!(recorded(&requested), requested);
        // Only the network policy has changed.
        let mut now = before.clone();
        now.networks[0]
            .reach
            .clone_from(&requested.networks[0].reach);
        assert_eq!(recorded(&now), now);
        // The process of the VM cannot insert other values.
        assert_eq!(recorded(&read(spec(4, "9MiB", "everything", "x"))), before);
    }

    #[test]
    fn the_recorded_spec_has_the_new_values() {
        let limit = |size: &str| json!({ "bandwidth": size });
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
