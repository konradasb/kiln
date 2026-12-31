//! The positions of the removable devices among all virtio devices.
//!
//! The virtio devices have the order of the spec: disks, network cards, devices that cannot be
//! removed, shared directories, vhost-user devices and pmem devices. The number of the devices in
//! the middle depends on several settings, so the last three kinds are counted from the end.

use kiln_spec::VmSpec;

use crate::DeviceKind;
use crate::machine::board::SlotDevice;

/// The kinds of virtio devices that can be removed.
const VIRTIO_KINDS: [DeviceKind; 5] = [
    DeviceKind::Disk,
    DeviceKind::Network,
    DeviceKind::Share,
    DeviceKind::VhostUser,
    DeviceKind::Pmem,
];

/// A device that can be removed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RemovableDevice {
    /// The kind of the device.
    pub(crate) kind: DeviceKind,
    /// The index among the devices of this kind, in the order of the spec.
    pub(crate) index: usize,
}

/// The positions of the devices of a machine.
#[derive(Clone, Copy, Debug)]
pub(super) struct DevicePositions<'spec> {
    /// The spec of the machine.
    pub(super) spec: &'spec VmSpec,
    /// The number of virtio devices, including those that cannot be removed.
    pub(super) virtio_count: usize,
}

impl DevicePositions<'_> {
    /// Returns the kind and the index of a device, if it can be removed. This is the inverse of
    /// [`Self::slot_device_of`].
    pub(super) fn device_at(&self, device: SlotDevice) -> Option<RemovableDevice> {
        let position = match device {
            SlotDevice::Virtio(position) => position,
            SlotDevice::Host(index) => {
                let kind = DeviceKind::Host;
                let exists = index < self.spec.host_devices.len();
                return exists.then_some(RemovableDevice { kind, index });
            }
        };
        VIRTIO_KINDS.into_iter().find_map(|kind| {
            let index = position.checked_sub(self.first_of(kind))?;
            let exists = index < kind.ids(self.spec).len();
            exists.then_some(RemovableDevice { kind, index })
        })
    }

    /// Returns the place of a device in the slots.
    pub(super) fn slot_device_of(&self, device: RemovableDevice) -> SlotDevice {
        let RemovableDevice { kind, index } = device;
        match kind {
            DeviceKind::Host => SlotDevice::Host(index),
            kind => SlotDevice::Virtio(self.first_of(kind).saturating_add(index)),
        }
    }

    /// Returns the position of the first device of this kind, or that of a new one if there is
    /// none.
    pub(super) fn first_of(&self, kind: DeviceKind) -> usize {
        let from_end = |count: usize| self.virtio_count.saturating_sub(count);
        let spec = self.spec;
        let (vhost_user, pmem) = (spec.vhost_user.len(), spec.pmem.len());
        match kind {
            // The devices of the host are no virtio devices, and have positions of their own.
            DeviceKind::Disk | DeviceKind::Host => 0,
            DeviceKind::Network => spec.disks.len(),
            DeviceKind::Share => {
                let behind = vhost_user.saturating_add(pmem);
                from_end(behind.saturating_add(spec.shares.len()))
            }
            DeviceKind::VhostUser => from_end(vhost_user.saturating_add(pmem)),
            DeviceKind::Pmem => from_end(pmem),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn each_position_belongs_to_one_device() {
        let spec: VmSpec = serde_json::from_value(json!({
            "disks": [{ "path": "/a" }, { "path": "/b" }],
            "networks": [{ "tap": "tap0" }],
            "shares": [{ "path": "/a" }, { "path": "/b" }, { "path": "/c" }],
            "vhost_user": [{ "type": "block", "socket": "/a" }],
            "pmem": [{ "path": "/a" }, { "path": "/b" }],
            "host_devices": [{ "address": "0000:01:00.0" }],
        }))
        .unwrap();
        // Two devices cannot be removed, such as the entropy device and the balloon.
        let positions = DevicePositions {
            spec: &spec,
            virtio_count: 11,
        };
        let kinds = (0..12).map(|position| {
            let device = positions.device_at(SlotDevice::Virtio(position))?;
            assert_eq!(
                positions.slot_device_of(device),
                SlotDevice::Virtio(position)
            );
            Some((device.kind, device.index))
        });
        let expected = [
            Some((DeviceKind::Disk, 0)),
            Some((DeviceKind::Disk, 1)),
            Some((DeviceKind::Network, 0)),
            None,
            None,
            Some((DeviceKind::Share, 0)),
            Some((DeviceKind::Share, 1)),
            Some((DeviceKind::Share, 2)),
            Some((DeviceKind::VhostUser, 0)),
            Some((DeviceKind::Pmem, 0)),
            Some((DeviceKind::Pmem, 1)),
            None,
        ];
        assert_eq!(kinds.collect::<Vec<_>>(), expected);

        let host = positions.device_at(SlotDevice::Host(0)).unwrap();
        assert_eq!((host.kind, host.index), (DeviceKind::Host, 0));
        assert_eq!(positions.slot_device_of(host), SlotDevice::Host(0));
        assert_eq!(positions.device_at(SlotDevice::Host(1)), None);
    }
}
