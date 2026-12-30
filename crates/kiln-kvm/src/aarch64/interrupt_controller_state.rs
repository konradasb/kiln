//! Access to the state of the interrupt controller, for snapshots and for a reset.
//!
//! The state consists of registers and of tables in the guest memory. The guest has reserved memory
//! for these tables, and KVM writes them there only on request.

use kiln_hypervisor::interrupt_controller_state::{RegisterValue, VcpuInterruptState};
use kiln_hypervisor::{HypervisorError, INTERRUPT_PINS, InterruptControllerState, vcpu_affinity};
use kvm_bindings::{
    KVM_DEV_ARM_ITS_CTRL_RESET, KVM_DEV_ARM_ITS_RESTORE_TABLES, KVM_DEV_ARM_ITS_SAVE_TABLES,
    KVM_DEV_ARM_VGIC_GRP_CPU_SYSREGS, KVM_DEV_ARM_VGIC_GRP_CTRL, KVM_DEV_ARM_VGIC_GRP_DIST_REGS,
    KVM_DEV_ARM_VGIC_GRP_ITS_REGS, KVM_DEV_ARM_VGIC_GRP_REDIST_REGS,
    KVM_DEV_ARM_VGIC_SAVE_PENDING_TABLES,
};

use super::super::refused;
use super::device::{Attribute, Device};
use super::interrupt_controller::{Gic, PRIVATE_INTERRUPTS};
use super::interrupt_controller_registers::{
    distributor, distributor_registers, redistributor, redistributor_registers, shared_register,
    shared_registers, translation_service, vcpu_interface,
};

/// A group of registers in one of the devices of KVM.
#[derive(Clone, Copy, Debug)]
struct RegisterGroup<'a> {
    /// The device.
    device: &'a Device,
    /// The group of attributes.
    group: u32,
    /// The affinity of the vCPU, or 0 if the registers do not belong to a vCPU.
    affinity: u32,
}

impl RegisterGroup<'_> {
    /// Returns the attribute of a register.
    fn attribute(&self, register: u32) -> Attribute {
        let number = u64::from(self.affinity) << 32 | u64::from(register);
        Attribute(self.group, number)
    }

    /// Reads registers.
    fn read(
        &self,
        registers: impl IntoIterator<Item = u32>,
    ) -> Result<Vec<RegisterValue>, HypervisorError> {
        let values = registers.into_iter().map(|register| {
            let value = self.device.get(self.attribute(register));
            value
                .map(|value| RegisterValue(register, value))
                .map_err(refused("read the state of the interrupt controller"))
        });
        values.collect()
    }

    /// Writes registers.
    fn write(
        &self,
        values: impl IntoIterator<Item = RegisterValue>,
    ) -> Result<(), HypervisorError> {
        values
            .into_iter()
            .try_for_each(|RegisterValue(register, value)| {
                self.device
                    .set(self.attribute(register), value)
                    .map_err(refused("write the state of the interrupt controller"))
            })
    }
}

impl Gic {
    /// Writes the tables of the interrupt controller to the guest memory, and returns the rest of
    /// its state. No vCPU may run.
    pub(super) fn save(&self) -> Result<InterruptControllerState, HypervisorError> {
        for (device, operation) in [
            (&self.controller, KVM_DEV_ARM_VGIC_SAVE_PENDING_TABLES),
            (&self.translation_service, KVM_DEV_ARM_ITS_SAVE_TABLES),
        ] {
            device
                .perform(control(operation))
                .map_err(refused("write the interrupt tables to the guest memory"))?;
        }
        Ok(without_unknown_active_priorities(self.read_registers()?))
    }

    /// Sets the state. The guest memory must contain the tables. No vCPU may run.
    pub(super) fn restore(&self, state: &InterruptControllerState) -> Result<(), HypervisorError> {
        self.clear(state.vcpus.len())?;
        self.distributor()
            .write(state.distributor.iter().copied())?;
        for (index, vcpu) in (0..).zip(&state.vcpus) {
            self.redistributor(index)
                .write(vcpu.redistributor.iter().copied())?;
            self.interface(index)
                .write(vcpu.interface.iter().copied())?;
        }
        for value in &state.translation_service {
            if value.0 == translation_service::CONTROL {
                self.translation_service
                    .perform(control(KVM_DEV_ARM_ITS_RESTORE_TABLES))
                    .map_err(refused("read the interrupt tables in the guest memory"))?;
            }
            // KVM changes the value 0, which the register has before the first use of the ITS.
            if *value != RegisterValue(translation_service::COMMAND_QUEUE, 0) {
                self.translation().write([*value])?;
            }
        }
        Ok(())
    }

    /// Returns whether the shared interrupt of a pin is enabled. No vCPU may run.
    pub(super) fn is_enabled(&self, pin: u32) -> Result<bool, HypervisorError> {
        let register = shared_register(distributor::ENABLED);
        let enabled = value_of(&self.distributor().read([register])?, register);
        Ok(enabled >> pin & 1 != 0)
    }

    /// Resets the interrupt controller to the state after its start. No vCPU may run.
    pub(super) fn reset(&self) -> Result<(), HypervisorError> {
        self.restore(&after_reset(self.read_registers()?))
    }

    /// Returns the state without writing the tables.
    fn read_registers(&self) -> Result<InterruptControllerState, HypervisorError> {
        let mut vcpus = Vec::new();
        for index in 0.. {
            let redistributor = self.redistributor(index);
            vcpus.push(VcpuInterruptState {
                redistributor: redistributor.read(redistributor_registers())?,
                interface: self.read_interface(index)?,
            });
            let position = redistributor.read([redistributor::POSITION])?;
            if position
                .iter()
                .any(|RegisterValue(_, value)| value & redistributor::IS_LAST != 0)
            {
                break;
            }
        }
        Ok(InterruptControllerState {
            distributor: self.distributor().read(distributor_registers())?,
            vcpus,
            translation_service: self.translation().read(translation_service::REGISTERS)?,
            opaque: None,
        })
    }

    /// Reads the system registers of a vCPU interface.
    fn read_interface(&self, index: u32) -> Result<Vec<RegisterValue>, HypervisorError> {
        let interface = self.interface(index);
        let mut values = interface.read([vcpu_interface::CONTROL])?;
        let control = values
            .first()
            .map_or(0, |RegisterValue(_, control)| *control);
        let count = vcpu_interface::active_priority_registers(control);
        let priorities = vcpu_interface::ACTIVE_PRIORITIES.into_iter();
        let priorities = priorities.flat_map(|first| {
            (first..).take_while(move |register| register.abs_diff(first) < count)
        });
        values.extend(interface.read(vcpu_interface::OTHERS.into_iter().chain(priorities))?);
        Ok(values)
    }

    /// Removes all parts of the state that a write to the registers in a saved state cannot remove:
    /// the message-signalled interrupts, and the enabled and active interrupts.
    fn clear(&self, vcpu_count: usize) -> Result<(), HypervisorError> {
        self.translation_service
            .perform(control(KVM_DEV_ARM_ITS_CTRL_RESET))
            .map_err(refused("reset the interrupt translation service"))?;
        let all = |register| RegisterValue(register, u32::MAX.into());
        for index in (0..).take(vcpu_count) {
            self.redistributor(index).write([
                RegisterValue(redistributor::CONTROL, 0),
                all(redistributor::PRIVATE | distributor::DISABLE),
                all(redistributor::PRIVATE | distributor::DEACTIVATE),
            ])?;
        }
        let shared = [distributor::DISABLE, distributor::DEACTIVATE];
        let shared = shared
            .into_iter()
            .flat_map(|base| shared_registers(base, 1));
        self.distributor().write(shared.map(all))
    }

    /// Returns the registers of the distributor.
    fn distributor(&self) -> RegisterGroup<'_> {
        RegisterGroup {
            device: &self.controller,
            group: KVM_DEV_ARM_VGIC_GRP_DIST_REGS,
            affinity: 0,
        }
    }

    /// Returns the registers of the redistributor of a vCPU.
    fn redistributor(&self, index: u32) -> RegisterGroup<'_> {
        RegisterGroup {
            device: &self.controller,
            group: KVM_DEV_ARM_VGIC_GRP_REDIST_REGS,
            affinity: vcpu_affinity(index),
        }
    }

    /// Returns the system registers of a vCPU interface.
    fn interface(&self, index: u32) -> RegisterGroup<'_> {
        RegisterGroup {
            device: &self.controller,
            group: KVM_DEV_ARM_VGIC_GRP_CPU_SYSREGS,
            affinity: vcpu_affinity(index),
        }
    }

    /// Returns the registers of the ITS.
    fn translation(&self) -> RegisterGroup<'_> {
        RegisterGroup {
            device: &self.translation_service,
            group: KVM_DEV_ARM_VGIC_GRP_ITS_REGS,
            affinity: 0,
        }
    }
}

/// Returns the state without active priorities that belong to no active interrupt.
///
/// A vCPU that handles a message-signalled interrupt has an active priority, which masks other
/// interrupts until the vCPU signals the end of the interrupt. The architecture has no active
/// state for this type of interrupt, so a restored interrupt controller does not know the
/// interrupt. Not every host then clears the priority at the end of the interrupt: a host that
/// is a VM on an Apple M4 does not. The vCPU would never receive an interrupt again. Without
/// the priority, the end of the interrupt has no effect.
fn without_unknown_active_priorities(
    mut state: InterruptControllerState,
) -> InterruptControllerState {
    let active_pins = value_of(&state.distributor, shared_register(distributor::ACTIVE));
    let targets = |affinity: u32| {
        let pins = (0..INTERRUPT_PINS).filter(|pin| active_pins >> pin & 1 != 0);
        let mut registers = pins.map(|pin| {
            let interrupt = PRIVATE_INTERRUPTS.saturating_add(pin);
            distributor::TARGETS.saturating_add(interrupt.saturating_mul(8))
        });
        registers.any(|register| value_of(&state.distributor, register) == u64::from(affinity))
    };
    let private = redistributor::PRIVATE | distributor::ACTIVE;
    for (index, vcpu) in (0..).zip(&mut state.vcpus) {
        if value_of(&vcpu.redistributor, private) != 0 || targets(vcpu_affinity(index)) {
            continue;
        }
        for RegisterValue(register, value) in &mut vcpu.interface {
            let is_priority = |first| (first..=first | 0b11).contains(register);
            if vcpu_interface::ACTIVE_PRIORITIES
                .into_iter()
                .any(is_priority)
            {
                *value = 0;
            }
        }
    }
    state
}

/// Returns the state after a reset of the same interrupt controller. Registers that describe
/// the interrupt controller keep their values. The state does not contain the addresses of the
/// tables, which have no specified value after a reset, and the registers of the ITS, which
/// [`Gic::clear`] resets.
fn after_reset(mut state: InterruptControllerState) -> InterruptControllerState {
    for RegisterValue(register, value) in &mut state.distributor {
        match *register {
            distributor::VERSION | distributor::FEATURES => {}
            // Without a security extension, all interrupts are in group 1.
            distributor::GROUPS..distributor::ENABLED => *value = u32::MAX.into(),
            // KVM starts with edge detection for all shared interrupts.
            distributor::DETECTION..distributor::TARGETS => *value = 0xaaaa_aaaa,
            _ => *value = 0,
        }
    }
    for vcpu in &mut state.vcpus {
        vcpu.redistributor
            .retain(|RegisterValue(register, _)| !redistributor::TABLES.contains(register));
        for RegisterValue(register, value) in &mut vcpu.redistributor {
            *value = match register.checked_sub(redistributor::PRIVATE) {
                Some(distributor::GROUPS) => u32::MAX.into(),
                // KVM enables the 16 software-generated interrupts.
                Some(distributor::ENABLED) => u16::MAX.into(),
                _ => 0,
            };
        }
        for RegisterValue(register, value) in &mut vcpu.interface {
            *value = match *register {
                vcpu_interface::CONTROL => *value & !vcpu_interface::CONTROL_WRITABLE,
                _ => 0,
            };
        }
    }
    state.translation_service.clear();
    state
}

/// Returns the value of a register in a list, or 0 if the list does not contain the register.
fn value_of(registers: &[RegisterValue], register: u32) -> u64 {
    let mut registers = registers.iter();
    let found = registers.find(|RegisterValue(other, _)| *other == register);
    found.map_or(0, |RegisterValue(_, value)| *value)
}

/// Returns the attribute of an operation.
fn control(operation: u32) -> Attribute {
    Attribute(KVM_DEV_ARM_VGIC_GRP_CTRL, operation.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_priority_belongs_to_an_active_interrupt() {
        let priority = vcpu_interface::ACTIVE_PRIORITIES[1];
        // The first two values are the active interrupts of the distributor and the redistributor.
        // The pin 3 has the second vCPU as its target.
        for (shared, private, expected) in
            [(0, 0, [0, 0]), (0, 1 << 27, [7, 7]), (1 << 3, 0, [0, 7])]
        {
            let vcpu = VcpuInterruptState {
                redistributor: vec![RegisterValue(0x1_0300, private)],
                interface: vec![RegisterValue(priority, 7)],
            };
            let state = InterruptControllerState {
                distributor: vec![RegisterValue(0x304, shared), RegisterValue(0x6118, 1)],
                vcpus: vec![vcpu.clone(), vcpu],
                ..InterruptControllerState::default()
            };
            let state = without_unknown_active_priorities(state);
            let vcpus = state.vcpus.iter();
            let saved: Vec<_> = vcpus
                .map(|vcpu| value_of(&vcpu.interface, priority))
                .collect();
            assert_eq!(saved, expected);
        }
    }
}
