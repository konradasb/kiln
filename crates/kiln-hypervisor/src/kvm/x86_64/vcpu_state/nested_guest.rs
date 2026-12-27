//! The state of nested virtualisation, for guests that run VMs themselves.

use kiln_units::HexBytes;
use kvm_bindings::nested::KvmNestedStateBuffer;
use kvm_bindings::{
    KVM_STATE_NESTED_FORMAT_SVM, KVM_STATE_NESTED_GIF_SET, kvm_nested_state,
    kvm_vmx_nested_state_hdr,
};
use kvm_ioctls::VcpuFd;
use serde::{Deserialize, Serialize};
use zerocopy::{FromBytes, IntoBytes};

use super::{invalid, refused};
use crate::HypervisorError;

/// The value for an address that is not set.
const NO_ADDRESS: u64 = u64::MAX;

/// The size of the header of the state.
const HEADER: usize = size_of::<kvm_nested_state>();

/// The nested state of a vCPU in the format of KVM, which differs between Intel and AMD processors.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub(super) struct NestedGuest(HexBytes);

impl NestedGuest {
    /// Reads the nested state of a vCPU. Returns `None` if the guest does not use nested
    /// virtualisation.
    pub(super) fn read(vcpu: &VcpuFd) -> Result<Option<Self>, HypervisorError> {
        let mut state = KvmNestedStateBuffer::default();
        if vcpu.nested_state(&mut state).is_err() {
            // The host does not support nested virtualisation.
            return Ok(None);
        }
        if state.as_bytes().get(..HEADER) == none(&state).as_bytes().get(..HEADER) {
            return Ok(None);
        }
        let size = usize::try_from(state.size).unwrap_or(usize::MAX);
        let bytes = state.as_bytes().get(..size);
        bytes
            .map(|bytes| Some(Self(bytes.into())))
            .ok_or(invalid("nested guest"))
    }

    /// Writes the state to a vCPU without a nested state.
    pub(super) fn write(&self, vcpu: &VcpuFd) -> Result<(), HypervisorError> {
        vcpu.set_nested_state(&self.to_kvm()?)
            .map_err(refused("restore the nested virtualisation state"))
    }

    /// Converts the state to the structure of KVM.
    fn to_kvm(&self) -> Result<KvmNestedStateBuffer, HypervisorError> {
        let bytes = self.0.as_bytes();
        let mut whole = vec![0; size_of::<KvmNestedStateBuffer>()];
        whole
            .get_mut(..bytes.len())
            .ok_or(invalid("nested guest"))?
            .copy_from_slice(bytes);
        let state =
            KvmNestedStateBuffer::read_from_bytes(&whole).map_err(|_| invalid("nested guest"))?;
        // KVM reads the number of bytes in the field `size`.
        if bytes.len() >= HEADER && usize::try_from(state.size) == Ok(bytes.len()) {
            Ok(state)
        } else {
            Err(invalid("nested guest"))
        }
    }
}

/// Resets the nested state of a vCPU. This terminates a running nested guest.
pub(super) fn leave(vcpu: &VcpuFd) -> Result<(), HypervisorError> {
    let mut state = KvmNestedStateBuffer::default();
    if vcpu.nested_state(&mut state).is_err() {
        // The host does not support nested virtualisation.
        return Ok(());
    }
    vcpu.set_nested_state(&none(&state))
        .map_err(refused("reset the nested virtualisation state"))
}

/// Returns the state of a vCPU without nested virtualisation, in the same format as `state`.
fn none(state: &KvmNestedStateBuffer) -> KvmNestedStateBuffer {
    let mut none = KvmNestedStateBuffer::default();
    none.format = state.format;
    // The header is sufficient, because no nested guest exists.
    none.size = u32::try_from(HEADER).unwrap_or(u32::MAX);
    if u32::from(state.format) == KVM_STATE_NESTED_FORMAT_SVM {
        none.flags = u16::try_from(KVM_STATE_NESTED_GIF_SET).unwrap_or(0);
    } else {
        none.hdr.vmx = kvm_vmx_nested_state_hdr {
            vmxon_pa: NO_ADDRESS,
            vmcs12_pa: NO_ADDRESS,
            ..Default::default()
        };
    }
    none
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the state of a guest that has enabled VMX.
    fn hypervisor() -> KvmNestedStateBuffer {
        let mut state = none(&KvmNestedStateBuffer::default());
        state.hdr.vmx = kvm_vmx_nested_state_hdr {
            vmxon_pa: 0x1000,
            vmcs12_pa: NO_ADDRESS,
            ..Default::default()
        };
        state
    }

    #[test]
    fn the_length_must_match_the_size_field() {
        let state = hypervisor();
        let bytes = state.as_bytes();
        let saved = NestedGuest(bytes[..HEADER].into());
        assert_eq!(saved.to_kvm().unwrap().as_bytes(), bytes);
        for size in [0, 7, HEADER - 1, HEADER + 1, bytes.len()] {
            assert!(NestedGuest(bytes[..size].into()).to_kvm().is_err());
        }
        let too_long = NestedGuest(vec![0; bytes.len() + 1][..].into());
        assert!(too_long.to_kvm().is_err());
    }
}
