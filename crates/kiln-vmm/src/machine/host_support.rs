//! The features that the operating system of the host lacks.
//!
//! The modules `linux` and `macos` list them. A machine checks its spec here before it opens a file
//! or starts a process, so that the error names the feature and not a failed system call. See
//! decision 0261.

use std::fmt::{self, Display, Formatter};

use kiln_spec::{DiskSpec, HugePages, NetworkBackend, NetworkSpec, VmSpec};

use super::MachineError;
use crate::system;

/// A feature that not all operating systems offer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostFeature {
    /// Network cards on a tap device, which exists already or which Kiln creates.
    HostNetworks,
    /// Network cards that connect to a running userspace network stack.
    NetworkSockets,
    /// Directories of the host, whose servers are confined processes.
    SharedDirectories,
    /// Devices in other processes.
    VhostUserDevices,
    /// PCI devices of the host.
    HostDevices,
    /// Disks and layers from a server, whose protocol needs sockets that keep message boundaries.
    DiskServers,
    /// Disks that bypass the page cache.
    DirectIo,
    /// Huge pages that the administrator has reserved.
    ReservedHugePages,
    /// The record of the memory that a guest has changed.
    ChangedMemory,
    /// Forks of a running VM.
    Forks,
    /// Snapshots, restores and migrations.
    Snapshots,
    /// Crash dumps, which need the state of the devices of a paused machine, as a snapshot does.
    CrashDumps,
}

impl HostFeature {
    /// Returns an error if the operating system lacks the feature.
    pub(crate) fn require(self) -> Result<(), MachineError> {
        if self.is_available() {
            Ok(())
        } else {
            Err(MachineError::NotOnThisSystem { feature: self })
        }
    }

    /// Returns whether the operating system offers the feature.
    pub(super) fn is_available(self) -> bool {
        !system::MISSING_FEATURES.contains(&self)
    }
}

impl Display for HostFeature {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::HostNetworks => "network cards with the backend `automatic` or `tap`",
            Self::NetworkSockets => "network cards with a `socket`",
            Self::SharedDirectories => "shared directories",
            Self::VhostUserDevices => "vhost-user devices",
            Self::HostDevices => "PCI devices of the host",
            Self::DiskServers => "disk servers",
            Self::DirectIo => "disks with direct I/O",
            Self::ReservedHugePages => "reserved huge pages",
            Self::ChangedMemory => "incremental snapshots",
            Self::Forks => "forks",
            Self::Snapshots => "snapshots",
            Self::CrashDumps => "crash dumps",
        })
    }
}

/// Checks that the operating system offers all features that a spec uses.
pub(super) fn check_spec(spec: &VmSpec) -> Result<(), MachineError> {
    used_features(spec).try_for_each(HostFeature::require)
}

/// Returns the features that a spec uses.
fn used_features(spec: &VmSpec) -> impl Iterator<Item = HostFeature> {
    let lifecycle = &spec.lifecycle;
    let has_servers = |disk: &DiskSpec| disk.server.is_some() || disk.layer_server.is_some();
    let has_host_network = |card: &NetworkSpec| card.backend != NetworkBackend::User;
    let reserves = matches!(
        spec.memory.huge_pages,
        HugePages::Reserved2Mib | HugePages::Reserved1Gib
    );
    [
        (
            HostFeature::HostNetworks,
            spec.networks.iter().any(has_host_network),
        ),
        (
            HostFeature::NetworkSockets,
            spec.networks.iter().any(|card| card.socket.is_some()),
        ),
        (HostFeature::SharedDirectories, !spec.shares.is_empty()),
        (HostFeature::VhostUserDevices, !spec.vhost_user.is_empty()),
        (HostFeature::HostDevices, !spec.host_devices.is_empty()),
        (HostFeature::DiskServers, spec.disks.iter().any(has_servers)),
        (
            HostFeature::DirectIo,
            spec.disks.iter().any(|disk| disk.direct_io),
        ),
        (HostFeature::ReservedHugePages, reserves),
        (HostFeature::ChangedMemory, spec.memory.track_changes),
        (HostFeature::Forks, lifecycle.forkable),
        (HostFeature::Snapshots, lifecycle.panic_snapshot.is_some()),
        (HostFeature::CrashDumps, lifecycle.panic_dump.is_some()),
    ]
    .into_iter()
    .filter_map(|(feature, is_used)| is_used.then_some(feature))
}

#[cfg(test)]
mod tests {
    use kiln_spec::ShareSpec;

    use super::*;

    #[test]
    fn a_spec_names_the_features_that_it_uses() {
        let mut spec = VmSpec::default();
        spec.disks.push(DiskSpec::new("disk"));
        spec.networks.push(NetworkSpec {
            backend: NetworkBackend::User,
            ..NetworkSpec::default()
        });
        assert_eq!(used_features(&spec).next(), None);
        check_spec(&spec).unwrap();

        spec.networks[0].socket = Some("passt.sock".into());
        spec.networks.push(NetworkSpec::default());
        spec.disks[0].direct_io = true;
        spec.memory.huge_pages = HugePages::Reserved2Mib;
        spec.shares.push(ShareSpec {
            tag: None,
            path: "directory".into(),
            read_only: true,
            extended_attributes: false,
        });
        spec.lifecycle.forkable = true;
        spec.lifecycle.panic_dump = Some("dump".into());
        let expected = [
            HostFeature::HostNetworks,
            HostFeature::NetworkSockets,
            HostFeature::SharedDirectories,
            HostFeature::DirectIo,
            HostFeature::ReservedHugePages,
            HostFeature::Forks,
            HostFeature::CrashDumps,
        ];
        assert!(used_features(&spec).eq(expected));
    }

    #[test]
    fn a_missing_feature_is_named() {
        for feature in system::MISSING_FEATURES {
            let error = feature.require().unwrap_err().to_string();
            assert!(error.contains(&feature.to_string()), "{error}");
        }
    }
}
