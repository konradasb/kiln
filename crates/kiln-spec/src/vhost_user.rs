//! Virtio devices that other processes implement, over the vhost-user protocol.

use std::path::PathBuf;

use kiln_units::MacAddress;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::descriptors::PassedPath;
use crate::error::Step;
use crate::{SpecError, VmSpec, schema};

/// The maximum number of queues.
const MAX_QUEUES: u32 = 64;

/// The range of queue sizes that all back ends support.
const QUEUE_SIZES: std::ops::RangeInclusive<u32> = 16..=1024;

/// A virtio device that another process implements, the back end. Kiln connects to it over the
/// vhost-user protocol. The back end has access to the whole memory of the guest.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VhostUserSpec {
    /// The ID of the device. The default is `vhost0` for the first device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The device type.
    #[serde(rename = "type")]
    pub kind: VhostUserType,
    /// The path of the Unix socket on which the back end listens. The back end must be running
    /// before the VM is created or the device is added, and can be restarted while the VM runs.
    pub socket: PathBuf,
    /// The number of queues, including those that are not for requests. The default is the minimum
    /// for the type. Only `block`, `network`, `file-system` and `scsi` support more. A `network`
    /// device has two queues for each queue pair. Its control queue, which Kiln serves, is not
    /// included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 64))]
    pub queues: Option<u32>,
    /// The maximum number of descriptors in each queue: a power of two from 16 to 1024.
    #[serde(
        default = "default_queue_size",
        skip_serializing_if = "is_default_queue_size"
    )]
    #[schemars(range(min = 16, max = 1024))]
    pub queue_size: u32,
    /// The MAC address of a device of the type `network`. The default is a generated address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "schema::mac_address")]
    pub mac: Option<MacAddress>,
}

/// The type of a virtio device that another process implements.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VhostUserType {
    /// A disk, such as one of SPDK or `qemu-storage-daemon`.
    Block,
    /// A network card, such as one of `passt`, DPDK or Open vSwitch.
    Network,
    /// A file system, such as one of `virtiofsd`.
    FileSystem,
    /// A SCSI host bus adapter.
    Scsi,
    /// An entropy source.
    Entropy,
    /// A console.
    Console,
    /// A sound card.
    Sound,
    /// An I2C adapter.
    I2c,
    /// A GPIO controller.
    Gpio,
}

/// The host side of a vhost-user device.
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct VhostUserOverrides {
    /// The path of the Unix socket on which the back end listens. The back end must provide the
    /// same device as at the time of the snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socket: Option<PathBuf>,
}

/// Returns the default maximum number of descriptors in a queue.
const fn default_queue_size() -> u32 {
    256
}

/// Returns whether a queue has the default size.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes a reference"
)]
fn is_default_queue_size(size: &u32) -> bool {
    *size == default_queue_size()
}

impl VhostUserType {
    /// Returns the minimum number of queues.
    fn min_queues(self) -> u32 {
        match self {
            Self::Block | Self::Entropy | Self::I2c => 1,
            Self::Network | Self::FileSystem | Self::Console | Self::Gpio => 2,
            Self::Scsi => 3,
            Self::Sound => 4,
        }
    }

    /// Returns whether a device of this type can have more queues than the minimum.
    fn supports_more_queues(self) -> bool {
        matches!(
            self,
            Self::Block | Self::Network | Self::FileSystem | Self::Scsi
        )
    }

    /// Returns whether the guest memory contains all state of a device of this type, so that a
    /// snapshot can contain it. A back end of any other type has state of its own, such as open
    /// files.
    #[must_use]
    pub fn is_stateless(self) -> bool {
        matches!(self, Self::Block | Self::Network | Self::Entropy)
    }
}

impl VhostUserOverrides {
    /// Applies the overrides to a device.
    pub(crate) fn apply_to(&self, device: &mut VhostUserSpec) {
        if let Some(socket) = &self.socket {
            device.socket.clone_from(socket);
        }
    }
}

impl VhostUserSpec {
    /// Returns a device of this type with the default queues, whose back end listens at `socket`.
    pub fn new(kind: VhostUserType, socket: impl Into<PathBuf>) -> Self {
        Self {
            id: None,
            kind,
            socket: socket.into(),
            queues: None,
            queue_size: default_queue_size(),
            mac: None,
        }
    }

    /// Returns the number of queues.
    #[must_use]
    pub fn queue_count(&self) -> u32 {
        self.queues.unwrap_or_else(|| self.kind.min_queues())
    }

    /// Checks the fields.
    fn check(&self) -> Result<(), SpecError> {
        self.check_queues()
            .map_err(|error| error.within_field("queues"))?;
        let (problem, field) = if PassedPath::parse(&self.socket).is_some() {
            let problem = "Kiln connects to this socket again if the back end restarts, so this \
                           must be a path";
            (problem.to_owned(), "socket")
        } else if !self.queue_size.is_power_of_two() || !QUEUE_SIZES.contains(&self.queue_size) {
            let size = self.queue_size;
            let problem = format!("{size} is invalid: must be a power of two from 16 to 1024");
            (problem, "queue_size")
        } else if self.mac.is_some() && self.kind != VhostUserType::Network {
            let problem = "only a device of the `type` `network` has a MAC address";
            (problem.to_owned(), "mac")
        } else {
            return Ok(());
        };
        Err(SpecError::invalid(problem).within_field(field))
    }

    /// Checks the number of queues.
    fn check_queues(&self) -> Result<(), SpecError> {
        let (count, min) = (self.queue_count(), self.kind.min_queues());
        let problem = if self.kind.supports_more_queues() {
            if !(min..=MAX_QUEUES).contains(&count) {
                format!("{count} is invalid: must be from {min} to {MAX_QUEUES} for this `type`")
            } else if self.kind == VhostUserType::Network && !count.is_multiple_of(2) {
                format!("{count} is invalid: a device of this `type` has two for each queue pair")
            } else {
                return Ok(());
            }
        } else if count == min {
            return Ok(());
        } else {
            format!("{count} is invalid: a device of this `type` has {min}")
        };
        Err(SpecError::invalid(problem))
    }
}

impl VmSpec {
    /// Returns whether other processes can receive the guest memory, for the vhost-user devices of
    /// the VM or for those that a client may add.
    #[must_use]
    pub fn has_shared_memory(&self) -> bool {
        self.memory.shared || !self.vhost_user.is_empty()
    }

    /// Checks the vhost-user devices, and that the VM uses no function that requires Kiln to see
    /// the writes of the back ends.
    pub(crate) fn check_vhost_user(&self) -> Result<(), SpecError> {
        for (position, device) in self.vhost_user.iter().enumerate() {
            let checked = device.check();
            checked.map_err(|error| {
                let entry = error.within(Step::Entry(position));
                entry.within_field("vhost_user")
            })?;
        }
        let problem = if self.vhost_user.is_empty() {
            return Ok(());
        } else if self.lifecycle.forkable {
            "a child would share its memory with the parent; remove `lifecycle.forkable`"
        } else if self.memory.track_changes {
            "Kiln does not see what a back end writes to memory; remove `memory.track_changes`"
        } else {
            return Ok(());
        };
        Err(SpecError::invalid(problem).within_field("vhost_user"))
    }
}

#[cfg(test)]
mod tests {
    use kiln_error_codes::ErrorCode;
    use serde_json::{Value, json};

    use super::*;

    /// Returns the validated spec of a VM with these additional fields.
    fn check(fields: &Value) -> Result<VmSpec, SpecError> {
        let mut document = json!({ "boot": { "kernel": "/vmlinux" } });
        let fields = fields.as_object().unwrap().clone();
        document.as_object_mut().unwrap().extend(fields);
        let mut spec = VmSpec::from_value(document)?;
        spec.name_devices();
        spec.validate()?;
        Ok(spec)
    }

    #[test]
    fn each_type_has_a_default_number_of_queues() {
        for (name, count) in [
            ("block", 1),
            ("network", 2),
            ("file-system", 2),
            ("scsi", 3),
            ("entropy", 1),
            ("console", 2),
            ("sound", 4),
            ("i2c", 1),
            ("gpio", 2),
        ] {
            let device = json!({ "type": name, "socket": "/s" });
            let spec = check(&json!({ "vhost_user": [device] })).unwrap();
            assert_eq!(spec.vhost_user[0].queue_count(), count, "{name}");
            assert_eq!(spec.vhost_user[0].id.as_deref(), Some("vhost0"));
        }
    }

    #[test]
    fn some_types_support_more_queues() {
        for (name, count) in [
            ("block", 64),
            ("network", 64),
            ("file-system", 3),
            ("scsi", 4),
        ] {
            let device = json!({ "type": name, "socket": "/s", "queues": count });
            let spec = check(&json!({ "vhost_user": [device] })).unwrap();
            assert_eq!(spec.vhost_user[0].queue_count(), count, "{name}");
        }
    }

    #[test]
    fn an_invalid_device_is_refused() {
        for (device, pointer) in [
            (json!({ "queues": 0 }), "queues"),
            (json!({ "queues": 65 }), "queues"),
            (json!({ "type": "entropy", "queues": 2 }), "queues"),
            (json!({ "type": "scsi", "queues": 2 }), "queues"),
            (json!({ "type": "network", "queues": 3 }), "queues"),
            (json!({ "type": "network", "queues": 66 }), "queues"),
            (json!({ "queue_size": 8 }), "queue_size"),
            (json!({ "queue_size": 100 }), "queue_size"),
            (json!({ "queue_size": 2048 }), "queue_size"),
            (json!({ "mac": "06:00:00:00:00:01" }), "mac"),
            (json!({ "socket": "/dev/fd/5" }), "socket"),
            (json!({ "id": "a/b" }), "id"),
        ] {
            let mut document = json!({ "type": "block", "socket": "/s" });
            let fields = device.as_object().unwrap().clone();
            document.as_object_mut().unwrap().extend(fields);
            let error = check(&json!({ "vhost_user": [document] })).unwrap_err();
            assert_eq!(error.pointer(), format!("/vhost_user/0/{pointer}"));
            assert_eq!(error.code(), ErrorCode::InvalidValue);
        }
    }

    #[test]
    fn an_id_is_unique_among_all_devices() {
        let error = check(&json!({
            "disks": [{ "id": "data", "path": "/a" }],
            "vhost_user": [{ "id": "data", "type": "block", "socket": "/s" }],
        }));
        assert_eq!(error.unwrap_err().pointer(), "/vhost_user/0/id");
    }

    #[test]
    fn functions_that_need_all_writes_are_refused() {
        for other in [
            json!({ "lifecycle": { "forkable": true } }),
            json!({ "memory": { "track_changes": true } }),
        ] {
            check(&other).unwrap();
            let mut document = other.clone();
            document["vhost_user"] = json!([{ "type": "block", "socket": "/s" }]);
            let error = check(&document).unwrap_err();
            assert_eq!(error.pointer(), "/vhost_user", "{other}");
        }
    }
}
