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
    /// Restores whose memory arrives from a server.
    MemoryServers,
    /// Breakpoints and single steps in the guest for a debugger.
    Debuggers,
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

    /// Returns what to use instead, or `None` if nothing replaces the feature.
    pub(super) fn alternative(self) -> Option<&'static str> {
        match self {
            Self::HostNetworks => Some("use the backend `user`, as in `--net backend=user`"),
            Self::NetworkSockets => {
                Some("omit `socket`, so that Kiln starts the network stack itself")
            }
            Self::DiskServers => Some("use the path of an image on this host"),
            Self::DirectIo => Some("set `direct_io` of the disk to `false`"),
            Self::ReservedHugePages => Some("omit `memory.huge_pages`"),
            Self::MemoryServers => Some("restore the VM from the files of the snapshot"),
            Self::Debuggers => Some("examine a crash dump, which `kiln dump` writes"),
            Self::VhostUserDevices | Self::HostDevices => None,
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
            Self::VhostUserDevices => "vhost-user devices",
            Self::HostDevices => "PCI devices of the host",
            Self::DiskServers => "disk servers",
            Self::DirectIo => "disks with direct I/O",
            Self::ReservedHugePages => "reserved huge pages",
            Self::MemoryServers => "memory servers",
            Self::Debuggers => "debuggers of the guest kernel",
        })
    }
}

/// Checks a spec before anything is created from it: its values, and that the operating system
/// offers all features that it uses.
pub(crate) fn check_spec(spec: &VmSpec) -> Result<(), MachineError> {
    spec.validate()?;
    check_features(spec)
}

/// Checks that the operating system offers all features that a spec uses.
pub(crate) fn check_features(spec: &VmSpec) -> Result<(), MachineError> {
    used_features(spec).try_for_each(HostFeature::require)
}

/// Checks that the hypervisor of this system can continue an interrupt controller whose state is in
/// a private format, or is not.
///
/// # Errors
///
/// Fails if the state is from the hypervisor of another system.
pub(crate) fn check_interrupt_state(is_opaque: bool) -> Result<(), MachineError> {
    if is_opaque == system::HAS_OPAQUE_INTERRUPT_STATE {
        return Ok(());
    }
    Err(MachineError::OtherHypervisor {
        system: if is_opaque { "macOS" } else { "Linux" },
    })
}

/// Returns the features that a spec uses.
fn used_features(spec: &VmSpec) -> impl Iterator<Item = HostFeature> {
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
        (HostFeature::VhostUserDevices, !spec.vhost_user.is_empty()),
        (HostFeature::HostDevices, !spec.host_devices.is_empty()),
        (HostFeature::DiskServers, spec.disks.iter().any(has_servers)),
        (
            HostFeature::DirectIo,
            spec.disks.iter().any(|disk| disk.direct_io),
        ),
        (HostFeature::ReservedHugePages, reserves),
    ]
    .into_iter()
    .filter_map(|(feature, is_used)| is_used.then_some(feature))
}

#[cfg(test)]
mod tests {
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
        check_features(&spec).unwrap();

        spec.networks[0].socket = Some("passt.sock".into());
        spec.networks.push(NetworkSpec::default());
        spec.disks[0].direct_io = true;
        spec.memory.huge_pages = HugePages::Reserved2Mib;
        spec.lifecycle.forkable = true;
        let expected = [
            HostFeature::HostNetworks,
            HostFeature::NetworkSockets,
            HostFeature::DirectIo,
            HostFeature::ReservedHugePages,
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
