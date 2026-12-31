//! The flags for devices, which several commands have.
//!
//! The commands describe the flags differently in their help, but each flag means the same.

use serde_json::Value;

use crate::disk_flag::disk_table;
use crate::field_flags::Fields;
use crate::network_flag::network_table;

/// The devices of a command, by type. A new type is a compile error in each command until the
/// command has a flag for it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DeviceFlags<'flags> {
    /// The disks.
    pub(crate) disks: &'flags [Fields],
    /// The network cards.
    pub(crate) networks: &'flags [Fields],
    /// The shared directories.
    pub(crate) shares: &'flags [Fields],
    /// The vhost-user devices.
    pub(crate) vhost_user: &'flags [Fields],
    /// The pmem devices.
    pub(crate) pmem: &'flags [Fields],
    /// The PCI devices of the host.
    pub(crate) host_devices: &'flags [Fields],
}

impl DeviceFlags<'_> {
    /// Returns the lists of the spec with the devices of these flags.
    pub(crate) fn lists(self) -> [(&'static str, Vec<Value>); 6] {
        let tables = |flags: &[Fields], main: &str| {
            let tables = flags.iter().map(|fields| fields.to_table(main));
            tables.collect::<Vec<_>>()
        };
        [
            ("disks", self.disks.iter().map(disk_table).collect()),
            (
                "networks",
                self.networks.iter().map(network_table).collect(),
            ),
            ("shares", tables(self.shares, "path")),
            ("vhost_user", tables(self.vhost_user, "socket")),
            ("pmem", tables(self.pmem, "path")),
            ("host_devices", tables(self.host_devices, "address")),
        ]
    }
}
