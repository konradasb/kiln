//! The state of the interrupt controller, for snapshots and for a reset.
//!
//! The state consists of registers and of tables in the guest memory. The guest has reserved memory
//! for these tables, and KVM writes them there only on request. Each list of registers has the
//! order in which KVM must receive the values.

use kvm_bindings::{
    KVM_DEV_ARM_ITS_CTRL_RESET, KVM_DEV_ARM_ITS_RESTORE_TABLES, KVM_DEV_ARM_ITS_SAVE_TABLES,
    KVM_DEV_ARM_VGIC_GRP_CPU_SYSREGS, KVM_DEV_ARM_VGIC_GRP_CTRL, KVM_DEV_ARM_VGIC_GRP_DIST_REGS,
    KVM_DEV_ARM_VGIC_GRP_ITS_REGS, KVM_DEV_ARM_VGIC_GRP_REDIST_REGS,
    KVM_DEV_ARM_VGIC_SAVE_PENDING_TABLES,
};
use serde::{Deserialize, Serialize};

use super::super::refused;
use super::device::{Attribute, Device};
use super::interrupt_controller::{Gic, PRIVATE_INTERRUPTS};
use crate::{HypervisorError, INTERRUPT_PINS, vcpu_affinity};

/// The offsets of the registers of the distributor. A register with an array has an element for
/// each interrupt.
mod distributor {
    /// `GICD_CTLR`: enables the distributor.
    pub(super) const CONTROL: u32 = 0x0;
    /// `GICD_IIDR`: the version of the emulation in KVM. It affects the other registers.
    pub(super) const VERSION: u32 = 0x8;
    /// `GICD_TYPER2`: optional features.
    pub(super) const FEATURES: u32 = 0xc;
    /// `GICD_IGROUPR`: the interrupt groups, with 1 bit for each interrupt.
    pub(super) const GROUPS: u32 = 0x80;
    /// `GICD_ISENABLER`: the enabled interrupts, with 1 bit for each interrupt.
    pub(super) const ENABLED: u32 = 0x100;
    /// `GICD_ICENABLER`: disables interrupts, with 1 bit for each interrupt.
    pub(super) const DISABLE: u32 = 0x180;
    /// `GICD_ISPENDR`: the pending interrupts, with 1 bit for each interrupt.
    pub(super) const PENDING: u32 = 0x200;
    /// `GICD_ISACTIVER`: the active interrupts, with 1 bit for each interrupt.
    pub(super) const ACTIVE: u32 = 0x300;
    /// `GICD_ICACTIVER`: deactivates interrupts, with 1 bit for each interrupt.
    pub(super) const DEACTIVATE: u32 = 0x380;
    /// `GICD_IPRIORITYR`: the priorities, with 8 bits for each interrupt.
    pub(super) const PRIORITIES: u32 = 0x400;
    /// `GICD_ICFGR`: edge or level detection, with 2 bits for each interrupt.
    pub(super) const DETECTION: u32 = 0xc00;
    /// `GICD_IROUTER`: the target vCPUs, with 64 bits for each interrupt. KVM ignores the upper 32
    /// bits.
    pub(super) const TARGETS: u32 = 0x6000;
}

/// The offsets of the registers of a redistributor.
mod redistributor {
    /// `GICR_CTLR`: enables the message-signalled interrupts.
    pub(super) const CONTROL: u32 = 0x0;
    /// `GICR_TYPER`: the position of the redistributor.
    pub(super) const POSITION: u32 = 0x8;
    /// The bit of the last redistributor in [`POSITION`].
    pub(super) const IS_LAST: u64 = 1 << 4;
    /// `GICR_PROPBASER` and `GICR_PENDBASER`: the addresses of the tables for message-signalled
    /// interrupts, with 64 bits each.
    pub(super) const TABLES: [u32; 4] = [0x70, 0x74, 0x78, 0x7c];
    /// The registers for the private interrupts. They have the same layout as those of the
    /// distributor.
    pub(super) const PRIVATE: u32 = 0x1_0000;
}

/// The encodings of the system registers of the vCPU interface.
mod vcpu_interface {
    /// `ICC_CTLR_EL1`: the control register, which also contains the number of priority bits.
    pub(super) const CONTROL: u32 = system_register(12, 12, 4);
    /// The bits of [`CONTROL`] that a guest can change.
    pub(super) const CONTROL_WRITABLE: u64 = 0b11;
    /// `ICC_PMR_EL1`, `ICC_BPR0_EL1` and `ICC_BPR1_EL1`: the priority mask and the binary points,
    /// followed by `ICC_IGRPEN0_EL1` and `ICC_IGRPEN1_EL1`, which enable the groups.
    pub(super) const OTHERS: [u32; 5] = [
        system_register(4, 6, 0),
        system_register(12, 8, 3),
        system_register(12, 12, 3),
        system_register(12, 12, 6),
        system_register(12, 12, 7),
    ];
    /// `ICC_AP0R0_EL1` and `ICC_AP1R0_EL1`: the priorities of the active interrupts of a group. The
    /// next registers contain more priorities if the host has more than 5 priority bits.
    pub(super) const ACTIVE_PRIORITIES: [u32; 2] =
        [system_register(12, 8, 4), system_register(12, 9, 0)];

    /// Returns the encoding of a register with `op0` 3 and `op1` 0.
    const fn system_register(crn: u32, crm: u32, op2: u32) -> u32 {
        3 << 14 | crn << 7 | crm << 3 | op2
    }

    /// Returns the number of registers for the active priorities of a group.
    pub(super) fn active_priority_registers(control: u64) -> u32 {
        // The field `PRIbits` contains the number of bits minus one.
        match control >> 8 & 7 {
            6 => 4,
            5 => 2,
            _ => 1,
        }
    }
}

/// The offsets of the registers of the ITS.
mod translation_service {
    /// `GITS_CTLR`: enables the ITS.
    pub(super) const CONTROL: u32 = 0x0;
    /// `GITS_IIDR`: the version of the tables.
    pub(super) const VERSION: u32 = 0x4;
    /// `GITS_CBASER`: the address of the command queue.
    pub(super) const COMMAND_QUEUE: u32 = 0x80;
    /// All registers in the order of a restore: `GITS_IIDR`, `GITS_CBASER`, `GITS_CREADR`,
    /// `GITS_CWRITER`, `GITS_BASER0`, `GITS_BASER1` and `GITS_CTLR`. A write to `GITS_CBASER`
    /// changes `GITS_CREADR`, and the ITS must be enabled last.
    pub(super) const REGISTERS: [u32; 7] =
        [VERSION, COMMAND_QUEUE, 0x90, 0x88, 0x100, 0x108, CONTROL];
}

/// The state of the interrupt controller, except its tables in the guest memory.
///
/// The state can be from an untrusted source. KVM rejects or ignores unknown registers and
/// impossible values. All other invalid states affect only the guest.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InterruptControllerState {
    /// The registers of the distributor.
    distributor: Vec<RegisterValue>,
    /// The registers for each vCPU, by index.
    vcpus: Vec<VcpuInterruptState>,
    /// The registers of the ITS.
    translation_service: Vec<RegisterValue>,
}

/// The part of the interrupt controller that belongs to a vCPU.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct VcpuInterruptState {
    /// The registers of the redistributor.
    redistributor: Vec<RegisterValue>,
    /// The system registers of the vCPU interface.
    interface: Vec<RegisterValue>,
}

/// The offset or the encoding of a register, and its value.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct RegisterValue(u32, u64);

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
        Ok(self.read_registers()?.without_unknown_active_priorities())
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
        self.restore(&self.read_registers()?.after_reset())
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

impl InterruptControllerState {
    /// Returns the state without active priorities that belong to no active interrupt.
    ///
    /// A vCPU that handles a message-signalled interrupt has an active priority, which masks other
    /// interrupts until the vCPU signals the end of the interrupt. The architecture has no active
    /// state for this type of interrupt, so a restored interrupt controller does not know the
    /// interrupt. Not every host then clears the priority at the end of the interrupt: a host that
    /// is a VM on an Apple M4 does not. The vCPU would never receive an interrupt again. Without
    /// the priority, the end of the interrupt has no effect.
    fn without_unknown_active_priorities(mut self) -> Self {
        let active_pins = value_of(&self.distributor, shared_register(distributor::ACTIVE));
        let targets = |affinity: u32| {
            let pins = (0..INTERRUPT_PINS).filter(|pin| active_pins >> pin & 1 != 0);
            let mut registers = pins.map(|pin| {
                let interrupt = PRIVATE_INTERRUPTS.saturating_add(pin);
                distributor::TARGETS.saturating_add(interrupt.saturating_mul(8))
            });
            registers.any(|register| value_of(&self.distributor, register) == u64::from(affinity))
        };
        let private = redistributor::PRIVATE | distributor::ACTIVE;
        for (index, vcpu) in (0..).zip(&mut self.vcpus) {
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
        self
    }

    /// Returns the state after a reset of the same interrupt controller. Registers that describe
    /// the interrupt controller keep their values. The state does not contain the addresses of the
    /// tables, which have no specified value after a reset, and the registers of the ITS, which
    /// [`Gic::clear`] resets.
    fn after_reset(mut self) -> Self {
        for RegisterValue(register, value) in &mut self.distributor {
            match *register {
                distributor::VERSION | distributor::FEATURES => {}
                // Without a security extension, all interrupts are in group 1.
                distributor::GROUPS..distributor::ENABLED => *value = u32::MAX.into(),
                // KVM starts with edge detection for all shared interrupts.
                distributor::DETECTION..distributor::TARGETS => *value = 0xaaaa_aaaa,
                _ => *value = 0,
            }
        }
        for vcpu in &mut self.vcpus {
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
        self.translation_service.clear();
        self
    }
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

/// Returns the registers of the distributor in the order of a restore. KVM queues a pending
/// interrupt only when the interrupt is enabled while the distributor is already enabled. A pending
/// interrupt also depends on its detection.
fn distributor_registers() -> impl Iterator<Item = u32> {
    let shared = [
        (distributor::GROUPS, 1),
        (distributor::PRIORITIES, 8),
        (distributor::DETECTION, 2),
        (distributor::PENDING, 1),
        (distributor::ACTIVE, 1),
        (distributor::ENABLED, 1),
    ];
    let targets = shared_registers(distributor::TARGETS, 64).step_by(2);
    [
        distributor::VERSION,
        distributor::FEATURES,
        distributor::CONTROL,
    ]
    .into_iter()
    .chain(targets)
    .chain(
        shared
            .into_iter()
            .flat_map(|(base, bits)| shared_registers(base, bits)),
    )
}

/// Returns the register of an array in the distributor that has one bit for each pin.
const fn shared_register(base: u32) -> u32 {
    // The first register of the array belongs to the private interrupts.
    base | 4
}

/// Returns the registers of an array in the distributor that belong to shared interrupts. The array
/// has this number of bits for each interrupt.
fn shared_registers(base: u32, bits: u32) -> impl Iterator<Item = u32> {
    array(base, PRIVATE_INTERRUPTS, INTERRUPT_PINS, bits)
}

/// Returns the registers of a redistributor in the order of a restore. The type of detection cannot
/// be changed for private interrupts.
fn redistributor_registers() -> impl Iterator<Item = u32> {
    let private = [
        (distributor::GROUPS, 1),
        (distributor::PRIORITIES, 8),
        (distributor::PENDING, 1),
        (distributor::ACTIVE, 1),
        (distributor::ENABLED, 1),
    ];
    let private = private
        .into_iter()
        .flat_map(|(base, bits)| array(redistributor::PRIVATE | base, 0, PRIVATE_INTERRUPTS, bits));
    redistributor::TABLES
        .into_iter()
        .chain(private)
        .chain([redistributor::CONTROL])
}

/// Returns the offsets of the 32-bit registers of an array that belong to `count` interrupts from
/// the interrupt `first`. The array has this number of bits for each interrupt.
fn array(base: u32, first: u32, count: u32, bits: u32) -> impl Iterator<Item = u32> {
    let bytes = |interrupts: u32| interrupts.saturating_mul(bits) / 8;
    let start = base.saturating_add(bytes(first));
    (start..start.saturating_add(bytes(count))).step_by(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_have_the_offsets_of_the_specification() {
        let distributor: Vec<_> = distributor_registers().collect();
        assert_eq!(distributor.len(), 49);
        for register in [
            0x8, 0x84, 0x104, 0x204, 0x304, 0x420, 0x43c, 0xc08, 0xc0c, 0x6100, 0x61f8,
        ] {
            assert!(distributor.contains(&register), "{register:#x}");
        }
        assert!(
            distributor
                .iter()
                .all(|register| ![0x80, 0x88, 0x440, 0x6104].contains(register))
        );

        let redistributor: Vec<_> = redistributor_registers().collect();
        assert_eq!(redistributor.len(), 17);
        for register in [
            0x70, 0x1_0080, 0x1_0100, 0x1_0200, 0x1_0300, 0x1_0400, 0x1_041c,
        ] {
            assert!(redistributor.contains(&register), "{register:#x}");
        }
    }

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
                translation_service: Vec::new(),
            };
            let state = state.without_unknown_active_priorities();
            let vcpus = state.vcpus.iter();
            let saved: Vec<_> = vcpus
                .map(|vcpu| value_of(&vcpu.interface, priority))
                .collect();
            assert_eq!(saved, expected);
        }
    }

    #[test]
    fn the_number_of_active_priority_registers_depends_on_the_priority_bits() {
        let registers = [(4, 1), (5, 2), (6, 4)];
        for (field, count) in registers {
            assert_eq!(
                vcpu_interface::active_priority_registers(field << 8 | 3),
                count
            );
        }
    }
}
