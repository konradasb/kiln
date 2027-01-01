//! The activity of a VM, as counted by its devices and the host.

use kiln_block::DiskActivity;
use kiln_net::NetworkActivity;
use kiln_pmem::PmemActivity;
use kiln_shared_directory::ShareActivity;
use kiln_vsock::VsockActivity;

use super::{Phase, Vm};
use crate::VcpuActivity;
use crate::machine::Parts;

/// The activity of a VM since its process created it. The counters continue when the guest boots
/// again.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VmActivity {
    /// The vCPUs, by index.
    pub vcpus: Vec<VcpuActivity>,
    /// The disks, by ID, in the order of the spec.
    pub disks: Vec<(String, DiskActivity)>,
    /// The pmem devices, by ID, in the order of the spec.
    pub pmem: Vec<(String, PmemActivity)>,
    /// The network cards, by ID, in the order of the spec. Cards with vhost-net are missing,
    /// because Kiln does not count their frames.
    pub networks: Vec<(String, NetworkActivity)>,
    /// The shared directories, by tag, in the order of the spec.
    pub shares: Vec<(String, ShareActivity)>,
    /// The vsock device.
    pub vsock: Option<VsockActivity>,
}

impl Vm {
    /// Returns the activity of the VM, which is empty after its machine has been dropped. This does
    /// not interrupt the guest.
    #[must_use]
    pub fn activity(&self) -> VmActivity {
        let (Some(parts), Some(vcpus)) = (self.parts(), self.vcpu_activity()) else {
            return VmActivity::default();
        };
        let devices = parts.io_devices();
        // The constructors ensure that every disk, pmem device and network card has an ID, and
        // every shared directory a tag.
        let disks = self.disk_ids().map(str::to_owned);
        let pmem = self.spec.pmem.iter();
        let pmem = pmem.map(|device| device.id.clone().unwrap_or_default());
        let networks = self.spec.networks.iter();
        let networks = networks.map(|network| network.id.clone().unwrap_or_default());
        let shares = self.spec.shares.iter();
        let shares = shares.map(|share| share.tag.clone().unwrap_or_default());
        VmActivity {
            vcpus,
            disks: disks
                .zip(devices.disks.iter().map(|disk| disk.activity()))
                .collect(),
            pmem: pmem
                .zip(devices.pmem.iter().map(|device| device.activity()))
                .collect(),
            networks: networks
                .zip(&devices.networks)
                .filter_map(|(id, card)| Some((id, card.activity()?)))
                .collect(),
            shares: shares
                .zip(devices.shares.iter().map(|share| share.activity()))
                .collect(),
            vsock: devices.vsock.as_ref().map(|vsock| vsock.activity()),
        }
    }

    /// Announces the MAC addresses of the guest on the networks of the host, after a migration.
    pub(crate) fn announce_networks(&self) {
        if let Some(parts) = self.parts() {
            parts.io_devices().announce_networks();
        }
    }

    /// Returns the machine without its vCPUs, unless the machine has been dropped.
    pub(super) fn parts(&self) -> Option<&Parts> {
        Some(match &self.phase {
            Phase::Planned(_) => return None,
            Phase::Created(machine) | Phase::Paused(machine) => machine.parts(),
            Phase::Running(machine) => machine.parts(),
            Phase::Saving(saving) => saving.machine.parts(),
            Phase::Stopped(_, machine) => machine.as_ref()?.parts(),
        })
    }

    /// Returns the machine without its vCPUs, unless the machine has stopped or been dropped.
    pub(super) fn active_parts(&self) -> Option<&Parts> {
        match self.phase {
            Phase::Stopped(..) => None,
            _ => self.parts(),
        }
    }

    /// Returns the machine without its vCPUs for a change, unless the machine has been dropped.
    pub(super) fn parts_mut(&mut self) -> Option<&mut Parts> {
        Some(match &mut self.phase {
            Phase::Planned(_) => return None,
            Phase::Created(machine) | Phase::Paused(machine) => machine.parts_mut(),
            Phase::Running(machine) => machine.parts_mut(),
            Phase::Saving(saving) => saving.machine.parts_mut(),
            Phase::Stopped(_, machine) => machine.as_mut()?.parts_mut(),
        })
    }

    /// Returns the activity of the vCPUs, unless the machine has been dropped.
    fn vcpu_activity(&self) -> Option<Vec<VcpuActivity>> {
        Some(match &self.phase {
            Phase::Planned(_) => return None,
            Phase::Created(machine) | Phase::Paused(machine) => machine.vcpu_activity(),
            Phase::Running(machine) => machine.vcpu_activity(),
            Phase::Saving(saving) => saving.machine.vcpu_activity(),
            Phase::Stopped(_, machine) => machine.as_ref()?.vcpu_activity(),
        })
    }
}
