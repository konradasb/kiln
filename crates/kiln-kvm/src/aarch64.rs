//! The aarch64 part of the KVM backend: the vCPU registers, the clocks and the interrupt
//! controller.

mod debugging;
mod device;
mod external_abort;
mod interrupt_controller;
mod interrupt_controller_registers;
mod interrupt_controller_state;
mod vcpu;
mod vcpu_clock;
mod vcpu_state;
mod writable_features;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use kvm_bindings::{
    KVM_ARM_IRQ_TYPE_SHIFT, KVM_ARM_IRQ_TYPE_SPI, KVM_ARM_VCPU_PSCI_0_2,
    KVM_ARM_VCPU_PTRAUTH_ADDRESS, KVM_ARM_VCPU_PTRAUTH_GENERIC, KVM_ARM_VCPU_SVE,
    KVM_MSI_VALID_DEVID, kvm_vcpu_init,
};
use kvm_ioctls::{Cap, VmFd};

use super::vm::KvmVm;
use super::{Kvm, refused};
pub(super) use debugging::{set_debugging, trap};
use interrupt_controller::Gic;
use kiln_hypervisor::host_counter;
use kiln_hypervisor::{
    ClockReading, GicAddresses, HostFeatures, Hypervisor, HypervisorError, INTERRUPT_PINS,
    InterruptControllerState, MessageController, RegisterId, SavableInterruptController,
    VcpuFeatures, VcpuStart, VmArchitecture, WritableFeatures,
};
pub(super) use vcpu::{VcpuDetails, report_pause};

/// The KVM capabilities that only aarch64 requires, with their names for error messages. The
/// creation of a VM checks for the interrupt controller. KVM supports doorbells for any value, but
/// reports the capability `KVM_CAP_IOEVENTFD_NO_LENGTH` only on x86-64.
pub(super) const REQUIRED_CAPABILITIES: &[(Cap, &str)] = &[
    (Cap::ArmPsci02, "KVM_CAP_ARM_PSCI_0_2"),
    (Cap::ArmVmIPASize, "KVM_CAP_ARM_VM_IPA_SIZE"),
    (Cap::OneReg, "KVM_CAP_ONE_REG"),
    (Cap::DeviceCtrl, "KVM_CAP_DEVICE_CTRL"),
];

/// The number of interrupt lines, from line 0, that KVM routes to a pin of its interrupt
/// controller.
pub(super) const PIN_ROUTES: u32 = INTERRUPT_PINS;

/// The flags of a route for a message-signalled interrupt. The ITS requires the device ID.
pub(super) const MESSAGE_ROUTE_FLAGS: u32 = KVM_MSI_VALID_DEVID;

/// Raises the edge-triggered interrupt of a pin. KVM refuses this only before the start of the
/// interrupt controller, when no guest runs.
pub(super) fn raise_pin(vm: &VmFd, pin: u32) {
    let line = KVM_ARM_IRQ_TYPE_SPI << KVM_ARM_IRQ_TYPE_SHIFT
        | pin.saturating_add(interrupt_controller::PRIVATE_INTERRUPTS);
    for is_active in [true, false] {
        let _ = vm.set_irq_line(line, is_active);
    }
}

/// The largest size of guest addresses in bits. The page tables of the hypervisor for 40 bits have
/// three levels, and those for more bits have four, which makes each TLB miss slower.
const MAX_ADDRESS_BITS: u32 = 40;

/// The part of a KVM VM that depends on the architecture.
#[derive(Debug)]
pub(super) struct VmDetails {
    /// The processor type of the vCPUs, and all their optional features.
    target: kvm_vcpu_init,
    /// Whether the vCPUs lack SVE, although the host supports it.
    hides_vectors: AtomicBool,
    /// The interrupt controller.
    gic: Gic,
}

impl VmDetails {
    /// Prepares a new VM for its vCPUs.
    pub(super) fn prepare(kvm: &kvm_ioctls::Kvm, vm: &VmFd) -> Result<Self, HypervisorError> {
        let mut target = kvm_vcpu_init::default();
        vm.get_preferred_target(&mut target)
            .map_err(refused("determine the processor type"))?;
        let mut features = 1 << KVM_ARM_VCPU_PSCI_0_2;
        // KVM accepts pointer authentication only with both kinds of keys.
        if kvm.check_extension(Cap::ArmPtrAuthAddress)
            && kvm.check_extension(Cap::ArmPtrAuthGeneric)
        {
            features |= 1 << KVM_ARM_VCPU_PTRAUTH_ADDRESS | 1 << KVM_ARM_VCPU_PTRAUTH_GENERIC;
        }
        if kvm.check_extension(Cap::ArmSve) {
            features |= 1 << KVM_ARM_VCPU_SVE;
        }
        target.features[0] = features;
        external_abort::request_exits(vm)?;
        Ok(Self {
            target,
            hides_vectors: AtomicBool::new(false),
            gic: Gic::new(vm)?,
        })
    }

    /// Returns the processor type and the optional features for the initialisation of a vCPU. KVM
    /// requires the same features for all vCPUs of a VM.
    fn target(&self) -> kvm_vcpu_init {
        let mut target = self.target;
        if self.hides_vectors.load(Ordering::Relaxed) {
            target.features[0] &= !(1 << KVM_ARM_VCPU_SVE);
        }
        target
    }
}

/// Creates a VM.
pub(super) fn create_vm(kvm: &kvm_ioctls::Kvm) -> Result<VmFd, kvm_ioctls::Error> {
    kvm.create_vm_with_ipa_size(address_bits(kvm))
}

/// Returns the size of guest addresses in bits.
fn address_bits(kvm: &kvm_ioctls::Kvm) -> u32 {
    let limit = u32::try_from(kvm.get_host_ipa_limit()).unwrap_or(0);
    limit.min(MAX_ADDRESS_BITS)
}

impl HostFeatures for Kvm {
    fn guest_address_bits(&self) -> u32 {
        address_bits(&self.device)
    }

    /// KVM describes the processor only in the registers of a vCPU, so this requires a temporary
    /// VM.
    fn vcpu_features(&self, registers: &[RegisterId]) -> Result<VcpuFeatures, HypervisorError> {
        let vm = self.create_vm()?;
        let vcpu = vm.create_vcpu(0)?;
        vcpu.initialise(VcpuStart::Running)?;
        let registers = registers.iter().map(|id| Ok((*id, vcpu.register(*id)?)));
        Ok(VcpuFeatures {
            registers: registers.collect::<Result<_, HypervisorError>>()?,
            writable: vm.writable_features()?,
        })
    }

    fn message_controller(&self) -> MessageController {
        MessageController::TranslationService
    }
}

impl SavableInterruptController for KvmVm {
    fn save_interrupt_controller(&self) -> Result<InterruptControllerState, HypervisorError> {
        self.machine.details.gic.save()
    }

    fn restore_interrupt_controller(
        &self,
        state: &InterruptControllerState,
    ) -> Result<(), HypervisorError> {
        self.machine.details.gic.restore(state)
    }
}

impl VmArchitecture for KvmVm {
    fn clock(&self) -> Result<ClockReading, HypervisorError> {
        // The time cannot be before the epoch on a host with a correct clock.
        let wall = SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default();
        Ok(ClockReading {
            wall,
            host_counter: host_counter(),
        })
    }

    fn start_interrupt_controller(&self, addresses: &GicAddresses) -> Result<(), HypervisorError> {
        self.machine.details.gic.start(addresses)
    }

    fn savable_interrupt_controller(&self) -> Option<&dyn SavableInterruptController> {
        Some(self)
    }

    fn is_interrupt_enabled(&self, pin: u32) -> Result<bool, HypervisorError> {
        self.machine.details.gic.is_enabled(pin)
    }

    fn reset_interrupt_controller(&self) -> Result<(), HypervisorError> {
        self.machine.details.gic.reset()
    }

    fn hide_scalable_vectors(&self) {
        let hides_vectors = &self.machine.details.hides_vectors;
        hides_vectors.store(true, Ordering::Relaxed);
    }

    fn writable_features(&self) -> Result<WritableFeatures, HypervisorError> {
        writable_features::read(&self.machine.file)
    }
}
