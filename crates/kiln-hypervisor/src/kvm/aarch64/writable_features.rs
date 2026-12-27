//! The feature registers that a VM can limit.
//!
//! KVM gives a guest the features of the host. Since Linux 6.7, KVM accepts lower values for parts
//! of the feature registers, and returns a mask of these parts.

use std::ptr;

use kvm_bindings::{
    KVM_ARM_FEATURE_ID_RANGE, KVM_CAP_ARM_SUPPORTED_REG_MASK_RANGES, reg_mask_range,
};
use kvm_ioctls::VmFd;
use libc::c_ulong;
use vmm_sys_util::errno;
use vmm_sys_util::ioctl::ioctl_with_mut_ref;

use super::super::refused;
use crate::{FeatureRegister, HypervisorError};

/// The request `KVM_ARM_GET_REG_WRITABLE_MASKS`.
const GET_WRITABLE_MASKS: c_ulong = 0x8040_aeb6;

/// The number of registers in the reply: `KVM_ARM_FEATURE_ID_RANGE_SIZE`.
const REGISTERS: usize = 192;

/// The writable bits of the feature registers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WritableFeatures([u64; REGISTERS]);

impl WritableFeatures {
    /// Returns the masks of a kernel that does not let the VMM limit any feature.
    #[must_use]
    pub const fn none() -> Self {
        Self([0; REGISTERS])
    }

    /// Asks KVM for the writable bits. Before Linux 6.7, no bit is writable.
    pub(super) fn read(vm: &VmFd) -> Result<Self, HypervisorError> {
        let mut masks = Self::none();
        // The capability is a set of ranges.
        let ranges = vm.check_extension_raw(KVM_CAP_ARM_SUPPORTED_REG_MASK_RANGES.into());
        if ranges & 1 << KVM_ARM_FEATURE_ID_RANGE != 0 {
            read_masks(vm, &mut masks.0).map_err(refused("list the writable feature registers"))?;
        }
        Ok(masks)
    }

    /// Returns the writable bits of a register.
    #[must_use]
    pub fn bits(&self, register: FeatureRegister) -> u64 {
        self.0.get(register.index()).copied().unwrap_or(0)
    }
}

/// Reads the masks of all registers.
#[expect(unsafe_code, reason = "`kvm-ioctls` does not support this request")]
fn read_masks(vm: &VmFd, masks: &mut [u64; REGISTERS]) -> Result<(), kvm_ioctls::Error> {
    let mut request = reg_mask_range {
        addr: u64::try_from(ptr::from_mut(masks).expose_provenance()).unwrap_or(0),
        range: KVM_ARM_FEATURE_ID_RANGE,
        ..reg_mask_range::default()
    };
    // SAFETY: The descriptor belongs to a VM, for which KVM defines this request. The request reads
    // the structure, and writes `REGISTERS` 64-bit values to the array. Both live until the end of
    // this function, and nothing else accesses them during the call.
    let result = unsafe { ioctl_with_mut_ref(vm, GET_WRITABLE_MASKS, &mut request) };
    if result == 0 {
        Ok(())
    } else {
        Err(errno::Error::last())
    }
}
