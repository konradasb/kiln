//! The interrupt controller of a VM: a `GICv3` with an interrupt translation service (ITS), which
//! KVM emulates.
//!
//! KVM allocates the per-vCPU parts of the controller when it starts. All vCPUs must therefore
//! exist before the start, and no vCPU can be created after it.

use kvm_bindings::{
    KVM_DEV_ARM_VGIC_CTRL_INIT, KVM_DEV_ARM_VGIC_GRP_ADDR, KVM_DEV_ARM_VGIC_GRP_CTRL,
    KVM_DEV_ARM_VGIC_GRP_NR_IRQS, KVM_VGIC_ITS_ADDR_TYPE, KVM_VGIC_V3_ADDR_TYPE_DIST,
    KVM_VGIC_V3_ADDR_TYPE_REDIST, kvm_device_type_KVM_DEV_TYPE_ARM_VGIC_ITS,
    kvm_device_type_KVM_DEV_TYPE_ARM_VGIC_V3,
};
use kvm_ioctls::VmFd;

use super::super::refused;
use super::device::{Attribute, Device};
use kiln_hypervisor::{GicAddresses, HypervisorError, INTERRUPT_PINS};

/// The number of interrupt IDs that are private to each vCPU. The shared interrupts follow them.
pub(super) const PRIVATE_INTERRUPTS: u32 = 32;

/// The interrupt controller.
#[derive(Debug)]
pub(super) struct Gic {
    /// The distributor and the redistributors.
    pub(super) controller: Device,
    /// The ITS.
    pub(super) translation_service: Device,
}

impl Gic {
    /// Creates the interrupt controller of a VM, without its addresses.
    pub(super) fn new(vm: &VmFd) -> Result<Self, HypervisorError> {
        Ok(Self {
            controller: Device::new(
                vm,
                kvm_device_type_KVM_DEV_TYPE_ARM_VGIC_V3,
                "KVM_DEV_TYPE_ARM_VGIC_V3",
            )?,
            translation_service: Device::new(
                vm,
                kvm_device_type_KVM_DEV_TYPE_ARM_VGIC_ITS,
                "KVM_DEV_TYPE_ARM_VGIC_ITS",
            )?,
        })
    }

    /// Places the interrupt controller in the guest address space, and starts it.
    pub(super) fn start(&self, addresses: &GicAddresses) -> Result<(), HypervisorError> {
        let places = [
            (
                &self.controller,
                KVM_VGIC_V3_ADDR_TYPE_DIST,
                addresses.distributor,
            ),
            (
                &self.controller,
                KVM_VGIC_V3_ADDR_TYPE_REDIST,
                addresses.redistributors,
            ),
            (
                &self.translation_service,
                KVM_VGIC_ITS_ADDR_TYPE,
                addresses.message_controller,
            ),
        ];
        for (device, part, address) in places {
            let place = Attribute(KVM_DEV_ARM_VGIC_GRP_ADDR, part.into());
            device
                .set(place, address.as_u64())
                .map_err(refused("place the interrupt controller"))?;
        }
        let interrupts = PRIVATE_INTERRUPTS.saturating_add(INTERRUPT_PINS);
        self.controller
            .set(
                Attribute(KVM_DEV_ARM_VGIC_GRP_NR_IRQS, 0),
                interrupts.into(),
            )
            .map_err(refused("set the number of interrupts"))?;
        let start = Attribute(KVM_DEV_ARM_VGIC_GRP_CTRL, KVM_DEV_ARM_VGIC_CTRL_INIT.into());
        for device in [&self.controller, &self.translation_service] {
            device
                .perform(start)
                .map_err(refused("start the interrupt controller"))?;
        }
        Ok(())
    }
}
