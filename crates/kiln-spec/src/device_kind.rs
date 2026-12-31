//! The kinds of devices in a VM spec that have an ID.

use crate::VmSpec;

/// The kinds of devices that can be added to a running VM and removed from it.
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

impl DeviceKind {
    /// All kinds.
    pub const ALL: [Self; 6] = [
        Self::Disk,
        Self::Network,
        Self::Share,
        Self::VhostUser,
        Self::Pmem,
        Self::Host,
    ];

    /// The kinds whose IDs differ from each other. Only the tag of a shared directory can be the
    /// same as the ID of another device.
    pub const WITH_DISTINCT_IDS: [Self; 5] = [
        Self::Disk,
        Self::Network,
        Self::VhostUser,
        Self::Pmem,
        Self::Host,
    ];

    /// Returns the name of the kind, for messages.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Disk => "disk",
            Self::Network => "network card",
            Self::Share => "shared directory",
            Self::VhostUser => "vhost-user device",
            Self::Pmem => "pmem device",
            Self::Host => "host device",
        }
    }

    /// Returns the field of the spec with the devices of this kind.
    pub(crate) fn field(self) -> &'static str {
        match self {
            Self::Disk => "disks",
            Self::Network => "networks",
            Self::Share => "shares",
            Self::VhostUser => "vhost_user",
            Self::Pmem => "pmem",
            Self::Host => "host_devices",
        }
    }

    /// Returns the start of a generated ID. A number follows.
    #[must_use]
    pub fn id_prefix(self) -> &'static str {
        match self {
            Self::Disk => "disk",
            Self::Network => "net",
            Self::Share => "share",
            Self::VhostUser => "vhost",
            Self::Pmem => "pmem",
            Self::Host => "host",
        }
    }

    /// Returns the IDs of the devices of this kind, in the order of the spec.
    #[must_use]
    pub fn ids(self, spec: &VmSpec) -> Vec<Option<&str>> {
        /// Returns the ID of each device in a list.
        fn all<T>(devices: &[T], id_of: fn(&T) -> &Option<String>) -> Vec<Option<&str>> {
            let ids = devices.iter().map(id_of);
            ids.map(Option::as_deref).collect()
        }
        match self {
            Self::Disk => all(&spec.disks, |disk| &disk.id),
            Self::Network => all(&spec.networks, |card| &card.id),
            Self::Share => all(&spec.shares, |share| &share.tag),
            Self::VhostUser => all(&spec.vhost_user, |device| &device.id),
            Self::Pmem => all(&spec.pmem, |device| &device.id),
            Self::Host => all(&spec.host_devices, |device| &device.id),
        }
    }

    /// Like [`Self::ids`], for changes of the IDs.
    pub fn ids_mut(self, spec: &mut VmSpec) -> Vec<&mut Option<String>> {
        match self {
            Self::Disk => spec.disks.iter_mut().map(|disk| &mut disk.id).collect(),
            Self::Network => spec.networks.iter_mut().map(|card| &mut card.id).collect(),
            Self::Share => spec.shares.iter_mut().map(|share| &mut share.tag).collect(),
            Self::VhostUser => {
                let devices = spec.vhost_user.iter_mut();
                devices.map(|device| &mut device.id).collect()
            }
            Self::Pmem => {
                let devices = spec.pmem.iter_mut();
                devices.map(|device| &mut device.id).collect()
            }
            Self::Host => {
                let devices = spec.host_devices.iter_mut();
                devices.map(|device| &mut device.id).collect()
            }
        }
    }
}
