//! The kinds of devices that can be added to a running VM and removed from it.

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

impl DeviceKind {
    /// All kinds.
    pub(crate) const ALL: [Self; 6] = [
        Self::Disk,
        Self::Network,
        Self::Share,
        Self::VhostUser,
        Self::Pmem,
        Self::Host,
    ];

    /// Returns the name of the kind, for messages.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Disk => "disk",
            Self::Network => "network card",
            Self::Share => "shared directory",
            Self::VhostUser => "vhost-user device",
            Self::Pmem => "pmem device",
            Self::Host => "host device",
        }
    }

    /// Returns the IDs of the devices of this kind, in the order of the spec.
    pub(crate) fn ids(self, spec: &VmSpec) -> Vec<Option<&str>> {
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
}
