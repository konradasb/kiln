//! The registers of the interrupt controller that belong to its state.
//!
//! Each list of registers has the order in which KVM must receive the values.

use kiln_hypervisor::INTERRUPT_PINS;

use super::interrupt_controller::PRIVATE_INTERRUPTS;

/// The offsets of the registers of the distributor. A register with an array has an element for
/// each interrupt.
pub(super) mod distributor {
    /// `GICD_CTLR`: enables the distributor.
    pub(crate) const CONTROL: u32 = 0x0;
    /// `GICD_IIDR`: the version of the emulation in KVM. It affects the other registers.
    pub(crate) const VERSION: u32 = 0x8;
    /// `GICD_TYPER2`: optional features.
    pub(crate) const FEATURES: u32 = 0xc;
    /// `GICD_IGROUPR`: the interrupt groups, with 1 bit for each interrupt.
    pub(crate) const GROUPS: u32 = 0x80;
    /// `GICD_ISENABLER`: the enabled interrupts, with 1 bit for each interrupt.
    pub(crate) const ENABLED: u32 = 0x100;
    /// `GICD_ICENABLER`: disables interrupts, with 1 bit for each interrupt.
    pub(crate) const DISABLE: u32 = 0x180;
    /// `GICD_ISPENDR`: the pending interrupts, with 1 bit for each interrupt.
    pub(crate) const PENDING: u32 = 0x200;
    /// `GICD_ISACTIVER`: the active interrupts, with 1 bit for each interrupt.
    pub(crate) const ACTIVE: u32 = 0x300;
    /// `GICD_ICACTIVER`: deactivates interrupts, with 1 bit for each interrupt.
    pub(crate) const DEACTIVATE: u32 = 0x380;
    /// `GICD_IPRIORITYR`: the priorities, with 8 bits for each interrupt.
    pub(crate) const PRIORITIES: u32 = 0x400;
    /// `GICD_ICFGR`: edge or level detection, with 2 bits for each interrupt.
    pub(crate) const DETECTION: u32 = 0xc00;
    /// `GICD_IROUTER`: the target vCPUs, with 64 bits for each interrupt. KVM ignores the upper 32
    /// bits.
    pub(crate) const TARGETS: u32 = 0x6000;
}

/// The offsets of the registers of a redistributor.
pub(super) mod redistributor {
    /// `GICR_CTLR`: enables the message-signalled interrupts.
    pub(crate) const CONTROL: u32 = 0x0;
    /// `GICR_TYPER`: the position of the redistributor.
    pub(crate) const POSITION: u32 = 0x8;
    /// The bit of the last redistributor in [`POSITION`].
    pub(crate) const IS_LAST: u64 = 1 << 4;
    /// `GICR_PROPBASER` and `GICR_PENDBASER`: the addresses of the tables for message-signalled
    /// interrupts, with 64 bits each.
    pub(crate) const TABLES: [u32; 4] = [0x70, 0x74, 0x78, 0x7c];
    /// The registers for the private interrupts. They have the same layout as those of the
    /// distributor.
    pub(crate) const PRIVATE: u32 = 0x1_0000;
}

/// The encodings of the system registers of the vCPU interface.
pub(super) mod vcpu_interface {
    /// `ICC_CTLR_EL1`: the control register, which also contains the number of priority bits.
    pub(crate) const CONTROL: u32 = system_register(12, 12, 4);
    /// The bits of [`CONTROL`] that a guest can change.
    pub(crate) const CONTROL_WRITABLE: u64 = 0b11;
    /// `ICC_PMR_EL1`, `ICC_BPR0_EL1` and `ICC_BPR1_EL1`: the priority mask and the binary points,
    /// followed by `ICC_IGRPEN0_EL1` and `ICC_IGRPEN1_EL1`, which enable the groups.
    pub(crate) const OTHERS: [u32; 5] = [
        system_register(4, 6, 0),
        system_register(12, 8, 3),
        system_register(12, 12, 3),
        system_register(12, 12, 6),
        system_register(12, 12, 7),
    ];
    /// `ICC_AP0R0_EL1` and `ICC_AP1R0_EL1`: the priorities of the active interrupts of a group. The
    /// next registers contain more priorities if the host has more than 5 priority bits.
    pub(crate) const ACTIVE_PRIORITIES: [u32; 2] =
        [system_register(12, 8, 4), system_register(12, 9, 0)];

    /// Returns the encoding of a register with `op0` 3 and `op1` 0.
    const fn system_register(crn: u32, crm: u32, op2: u32) -> u32 {
        3 << 14 | crn << 7 | crm << 3 | op2
    }

    /// Returns the number of registers for the active priorities of a group.
    pub(crate) fn active_priority_registers(control: u64) -> u32 {
        // The field `PRIbits` contains the number of bits minus one.
        match control >> 8 & 7 {
            6 => 4,
            5 => 2,
            _ => 1,
        }
    }
}

/// The offsets of the registers of the ITS.
pub(super) mod translation_service {
    /// `GITS_CTLR`: enables the ITS.
    pub(crate) const CONTROL: u32 = 0x0;
    /// `GITS_IIDR`: the version of the tables.
    pub(crate) const VERSION: u32 = 0x4;
    /// `GITS_CBASER`: the address of the command queue.
    pub(crate) const COMMAND_QUEUE: u32 = 0x80;
    /// All registers in the order of a restore: `GITS_IIDR`, `GITS_CBASER`, `GITS_CREADR`,
    /// `GITS_CWRITER`, `GITS_BASER0`, `GITS_BASER1` and `GITS_CTLR`. A write to `GITS_CBASER`
    /// changes `GITS_CREADR`, and the ITS must be enabled last.
    pub(crate) const REGISTERS: [u32; 7] =
        [VERSION, COMMAND_QUEUE, 0x90, 0x88, 0x100, 0x108, CONTROL];
}

/// Returns the registers of the distributor in the order of a restore. KVM queues a pending
/// interrupt only when the interrupt is enabled while the distributor is already enabled. A pending
/// interrupt also depends on its detection.
pub(super) fn distributor_registers() -> impl Iterator<Item = u32> {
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
pub(super) const fn shared_register(base: u32) -> u32 {
    // The first register of the array belongs to the private interrupts.
    base | 4
}

/// Returns the registers of an array in the distributor that belong to shared interrupts. The array
/// has this number of bits for each interrupt.
pub(super) fn shared_registers(base: u32, bits: u32) -> impl Iterator<Item = u32> {
    array(base, PRIVATE_INTERRUPTS, INTERRUPT_PINS, bits)
}

/// Returns the registers of a redistributor in the order of a restore. The type of detection cannot
/// be changed for private interrupts.
pub(super) fn redistributor_registers() -> impl Iterator<Item = u32> {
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
