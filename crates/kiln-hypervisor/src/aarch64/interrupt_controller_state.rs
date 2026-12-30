//! The state of a `GICv3`.
//!
//! KVM provides a `GICv3` with an ITS. Its state consists of lists of registers, with their offsets
//! in the specification of the GIC, and of tables in the guest memory. Each list has the order in
//! which KVM must receive the values. The state of Hypervisor.framework is a block of bytes.

use kiln_units::HexBytes;
use serde::{Deserialize, Serialize};

/// The state of the interrupt controller, except its tables in the guest memory.
///
/// The state can be from an untrusted source. The hypervisor rejects or ignores unknown registers
/// and impossible values. All other invalid states affect only the guest.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InterruptControllerState {
    /// The registers of the distributor.
    pub distributor: Vec<RegisterValue>,
    /// The registers for each vCPU, by index.
    pub vcpus: Vec<VcpuInterruptState>,
    /// The registers of the ITS.
    pub translation_service: Vec<RegisterValue>,
    /// The state in the format of Hypervisor.framework, which does not reveal its registers. All
    /// other fields are then empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opaque: Option<HexBytes>,
}

/// The part of the interrupt controller that belongs to a vCPU.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VcpuInterruptState {
    /// The registers of the redistributor.
    pub redistributor: Vec<RegisterValue>,
    /// The system registers of the vCPU interface.
    pub interface: Vec<RegisterValue>,
}

/// The offset or the encoding of a register, and its value.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RegisterValue(pub u32, pub u64);
