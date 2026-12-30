//! Access to the hypervisor, and the features of the host.

use std::os::fd::BorrowedFd;

use kiln_hypervisor::{
    HostFeatures, Hypervisor, HypervisorError, MessageController, RegisterId, VcpuFeatures, Vm,
    WritableFeatures,
};

use crate::framework;
use crate::interrupt_controller;
use crate::registers::Register;
use crate::vcpu::constant_value;
use crate::vm::FrameworkVm;

/// The largest size of guest addresses in bits, which is also that of the KVM backend.
const MAX_ADDRESS_BITS: u32 = 40;

/// The hypervisor of macOS. A process can have only one VM at a time.
#[derive(Clone, Copy, Debug)]
pub struct HypervisorFramework {
    /// The size of guest addresses in bits.
    address_bits: u32,
    /// The maximum number of vCPUs per VM.
    max_vcpus: u32,
}

impl HypervisorFramework {
    /// Opens the hypervisor.
    ///
    /// # Errors
    ///
    /// Fails if macOS is older than version 26, or if the Mac does not support virtual machines. A
    /// missing entitlement of the program is found only by [`Hypervisor::create_vm`].
    pub fn open() -> Result<Self, HypervisorError> {
        Ok(Self {
            address_bits: framework::max_address_bits()?.min(MAX_ADDRESS_BITS),
            max_vcpus: framework::max_vcpus()?,
        })
    }
}

impl HostFeatures for HypervisorFramework {
    fn guest_address_bits(&self) -> u32 {
        self.address_bits
    }

    fn vcpu_features(&self, registers: &[RegisterId]) -> Result<VcpuFeatures, HypervisorError> {
        let read = |id: &RegisterId| {
            let value = Register::of(*id).map(constant_value).transpose()?.flatten();
            let action = "read";
            let value = value.ok_or(HypervisorError::Register { action, id: *id })?;
            Ok::<_, HypervisorError>((*id, value))
        };
        Ok(VcpuFeatures {
            registers: registers.iter().map(read).collect::<Result<_, _>>()?,
            writable: WritableFeatures::none(),
        })
    }

    fn message_controller(&self) -> MessageController {
        interrupt_controller::message_controller()
    }
}

impl Hypervisor for HypervisorFramework {
    fn create_vm(&self) -> Result<Box<dyn Vm>, HypervisorError> {
        Ok(Box::new(FrameworkVm::create(self.address_bits)?))
    }

    fn max_vcpus(&self) -> usize {
        usize::try_from(self.max_vcpus).unwrap_or(usize::MAX)
    }

    fn file(&self) -> Option<BorrowedFd<'_>> {
        None
    }
}
