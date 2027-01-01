//! The serializable state of a machine.

use kiln_core_file::Registers;
use kiln_file_server::SavedFiles;
use kiln_packet_filter::ResolvedAddress;
use kiln_spec::{VmSpec, list_of_devices, saved_spec};
use kiln_units::{GuestAddress, HexBytes};
use kiln_virtio::PciTransportState;
use serde::{Deserialize, Deserializer, Serialize};

use super::MachineError;
use super::architecture::{self, BoardState, SavedClocks, SavedVcpu};
use super::disk_identity::{DiskIdentity, disk_identities};
use super::host_hypervisor::open_hypervisor;
use super::memory_layout::GrownMemory;

/// The state of a machine at rest, without the guest memory.
///
/// This type has no version. It is part of the snapshot format (`docs/snapshot-format.md`), whose
/// version must change with it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MachineState {
    /// The spec, including all generated values. The host resources of the devices may be changed
    /// before a restore.
    #[serde(deserialize_with = "saved_spec")]
    pub spec: VmSpec,
    /// The vCPUs, by index.
    pub(super) vcpus: Vec<SavedVcpu>,
    /// The clocks.
    pub(super) clocks: SavedClocks,
    /// The devices on the board.
    pub(super) board: BoardState,
    /// The state of the hotplug memory, if there is any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) memory: Option<GrownMemory>,
    /// The open files of the guest in each shared directory, in the order of the spec.
    #[serde(
        default,
        deserialize_with = "shares",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub(super) shares: Vec<SavedFiles>,
    /// The first guest address of each pmem device, in the order of the spec. Snapshots of Kiln 1.0
    /// lack the addresses, which followed from the sizes of the images then.
    #[serde(
        default,
        deserialize_with = "pmem",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub(super) pmem: Vec<GuestAddress>,
    /// The addresses that each network card may reach because of the names that the guest has
    /// looked up, in the order of the spec. The list is empty if there are none.
    #[serde(
        default,
        deserialize_with = "resolved",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub(super) resolved: Vec<Vec<ResolvedAddress>>,
    /// The state of the back end of each vhost-user device, in the order of the spec. A device has
    /// none if its queues contain its whole state. The list is empty if no device has any. Kiln 1.0
    /// and earlier did not save VMs with such devices.
    #[serde(
        default,
        deserialize_with = "vhost_user",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub(super) vhost_user: Vec<Option<HexBytes>>,
    /// The identities of the disks in the snapshot, or of the temporary overlays of a VM that
    /// migrates. Snapshots of Kiln 1.0 lack them.
    #[serde(
        default,
        deserialize_with = "disk_identities",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub(crate) disk_identities: Vec<DiskIdentity>,
    /// The remaining time until the deadline of a VM that migrates, in milliseconds. A snapshot
    /// does not contain it, because the deadline of a restored VM counts from the restore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) time_to_deadline_ms: Option<u64>,
}

impl MachineState {
    /// Checks that the processor of this host can continue the guest, with the comparison of a
    /// restore. Neither the memory nor the devices of the guest are necessary.
    ///
    /// # Errors
    ///
    /// Fails if the processor is not suitable, or if the hypervisor is not available.
    pub fn check_processor(&self) -> Result<(), MachineError> {
        self.board.check_hypervisor()?;
        architecture::check_host(&self.vcpus, &self.clocks, &*open_hypervisor()?)
    }

    /// Returns the registers of each vCPU for a crash dump.
    pub(crate) fn processor_registers(&self) -> Vec<Registers> {
        let vcpus = self.vcpus.iter();
        vcpus
            .map(|vcpu| architecture::registers_of(&vcpu.state))
            .collect()
    }
}

/// Deserializes [`MachineState::shares`].
fn shares<'de, D: Deserializer<'de>>(source: D) -> Result<Vec<SavedFiles>, D::Error> {
    list_of_devices("shares", source)
}

/// Deserializes [`MachineState::pmem`].
fn pmem<'de, D: Deserializer<'de>>(source: D) -> Result<Vec<GuestAddress>, D::Error> {
    list_of_devices("pmem", source)
}

/// Deserializes [`MachineState::resolved`].
fn resolved<'de, D: Deserializer<'de>>(source: D) -> Result<Vec<Vec<ResolvedAddress>>, D::Error> {
    list_of_devices("resolved", source)
}

/// Deserializes [`MachineState::vhost_user`].
fn vhost_user<'de, D: Deserializer<'de>>(source: D) -> Result<Vec<Option<HexBytes>>, D::Error> {
    list_of_devices("vhost_user", source)
}

/// The state of a virtio device.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VirtioState {
    /// The PCI slot.
    pub(super) slot: u8,
    /// The state of the transport.
    pub(super) transport: PciTransportState,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_with_an_entry_for_each_device_has_a_limit() {
        let identity = r#"{ "disk": "", "contents": "" }"#;
        let share = r#"{ "next_node": 1, "next_handle": 0, "nodes": [], "handles": [] }"#;
        for (field, entry) in [
            ("shares", share),
            ("pmem", "0"),
            ("disk_identities", identity),
            ("resolved", "[]"),
            ("vhost_user", "null"),
            ("vhost_user", r#""""#),
        ] {
            let refusal = |count: usize| {
                let entries = vec![entry; count].join(",");
                let state = format!(r#"{{ "{field}": [{entries}] }}"#);
                let refused = serde_json::from_str::<MachineState>(&state);
                refused.unwrap_err().to_string()
            };
            let problem = refusal(256);
            assert!(problem.contains("missing field `spec`"), "{problem}");
            let expected = format!("a VM can have at most 256 entries in `{field}`");
            let problem = refusal(257);
            assert!(problem.contains(&expected), "{problem}");
        }
    }
}
