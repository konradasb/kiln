//! The parts of a vCPU that exist only on aarch64.

use std::ffi::c_int;

use kvm_bindings::{KVM_ARM_VCPU_POWER_OFF, KVM_ARM_VCPU_SVE};
use kvm_ioctls::VcpuFd;

use super::super::refused;
use super::super::vcpu::KvmVcpu;
use crate::{
    FloatingPointRegister, HypervisorError, RegisterId, VcpuAvailability, VcpuRegisters, VcpuStart,
};

/// The size of a scalable vector register in the interface of KVM, in bytes.
const SCALABLE_VECTOR_SIZE: usize = 256;

/// The part of a KVM vCPU that depends on the architecture.
#[derive(Debug, Default)]
pub(in crate::kvm) struct VcpuDetails {
    /// Whether the guest can use the vCPU.
    pub(super) availability: VcpuAvailability,
}

/// Informs the guest that the vCPU was paused. KVM has no such notification on aarch64.
pub(in crate::kvm) fn report_pause(_vcpu: &VcpuFd) {}

/// Reads a 64-bit register.
pub(super) fn read_register(vcpu: &VcpuFd, id: RegisterId) -> Result<u64, HypervisorError> {
    read_bytes(vcpu, id).map(u64::from_le_bytes)
}

/// Reads a register, whose size must be `SIZE` bytes.
fn read_bytes<const SIZE: usize>(
    vcpu: &VcpuFd,
    id: RegisterId,
) -> Result<[u8; SIZE], HypervisorError> {
    let mut value = [0; SIZE];
    match vcpu.get_one_reg(id.number(), &mut value) {
        Ok(size) if size == SIZE => Ok(value),
        _ => Err(unusable("read", id)),
    }
}

/// Writes a register. The length of `value` must be the size of the register.
pub(super) fn write_register(
    vcpu: &VcpuFd,
    id: RegisterId,
    value: &[u8],
) -> Result<(), HypervisorError> {
    match vcpu.set_one_reg(id.number(), value) {
        Ok(size) if size == value.len() => Ok(()),
        _ => Err(unusable("write", id)),
    }
}

/// Returns the error for a register that KVM cannot access.
pub(super) fn unusable(action: &'static str, id: RegisterId) -> HypervisorError {
    HypervisorError::Register { action, id }
}

impl KvmVcpu {
    /// Returns whether the vCPU has SVE.
    fn has_scalable_vectors(&self) -> bool {
        self.machine.details.target().features[0] & 1 << KVM_ARM_VCPU_SVE != 0
    }

    /// Reads a scalable vector register.
    fn scalable_vector(
        &self,
        index: u8,
    ) -> Result<(RegisterId, [u8; SCALABLE_VECTOR_SIZE]), HypervisorError> {
        let id = RegisterId::scalable_vector(index.into());
        Ok((id, read_bytes(&self.file, id)?))
    }
}

/// Returns the ID of a 32-bit floating-point register, or the index of a vector register.
fn id_or_vector(register: FloatingPointRegister) -> Result<RegisterId, u8> {
    match register {
        FloatingPointRegister::Vector(index) => Err(index),
        FloatingPointRegister::Status => Ok(RegisterId::FLOATING_POINT_STATUS),
        FloatingPointRegister::Control => Ok(RegisterId::FLOATING_POINT_CONTROL),
    }
}

impl VcpuRegisters for KvmVcpu {
    fn initialise(&self, start: VcpuStart) -> Result<(), HypervisorError> {
        let mut target = self.machine.details.target();
        if start == VcpuStart::PoweredOff {
            target.features[0] |= 1 << KVM_ARM_VCPU_POWER_OFF;
        }
        self.file
            .vcpu_init(&target)
            .map_err(refused("initialise a vCPU"))?;
        if target.features[0] & 1 << KVM_ARM_VCPU_SVE == 0 {
            return Ok(());
        }
        // This makes the vector lengths constant. They are those of the host.
        let feature = c_int::try_from(KVM_ARM_VCPU_SVE).unwrap_or_default();
        self.file
            .vcpu_finalize(&feature)
            .map_err(refused("enable SVE for a vCPU"))
    }

    fn register(&self, id: RegisterId) -> Result<u64, HypervisorError> {
        read_register(&self.file, id)
    }

    fn set_register(&self, id: RegisterId, value: u64) -> Result<(), HypervisorError> {
        write_register(&self.file, id, &value.to_le_bytes())
    }

    fn floating_point_register(
        &self,
        register: FloatingPointRegister,
    ) -> Result<u128, HypervisorError> {
        match id_or_vector(register) {
            Ok(id) => read_bytes(&self.file, id).map(|value| u32::from_le_bytes(value).into()),
            Err(index) if self.has_scalable_vectors() => {
                let (_, value) = self.scalable_vector(index)?;
                let low = value.first_chunk().copied().unwrap_or_default();
                Ok(u128::from_le_bytes(low))
            }
            Err(index) => {
                let id = RegisterId::vector(index.into());
                read_bytes(&self.file, id).map(u128::from_le_bytes)
            }
        }
    }

    fn set_floating_point_register(
        &self,
        register: FloatingPointRegister,
        value: u128,
    ) -> Result<(), HypervisorError> {
        let value = value.to_le_bytes();
        match id_or_vector(register) {
            Ok(id) => write_register(&self.file, id, &value[..4]),
            Err(index) if self.has_scalable_vectors() => {
                let (id, mut vector) = self.scalable_vector(index)?;
                vector[..value.len()].copy_from_slice(&value);
                write_register(&self.file, id, &vector)
            }
            Err(index) => write_register(&self.file, RegisterId::vector(index.into()), &value),
        }
    }
}
