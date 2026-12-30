//! The entries of the GIC and its CPU interfaces.

use crate::{AcpiError, ArmHardware, MessageController, ProcessorHotplug};

/// The version of the GIC.
const GIC_VERSION: u8 = 3;

/// The ID of the interrupt translation service.
pub(crate) const TRANSLATION_SERVICE: u32 = 0;

/// The affinity fields in `MPIDR_EL1`. The other bits are constants and flags.
const AFFINITY: u64 = 0xff_00ff_ffff;

/// Returns the content of the table.
pub(super) fn content(
    hardware: &ArmHardware,
    hotplug: Option<ProcessorHotplug>,
) -> Result<Vec<u8>, AcpiError> {
    let gic = &hardware.interrupt_controller;
    // The address of the local interrupt controllers of a PC, and the flags of a PC.
    let mut content = vec![0; 8];
    for (index, affinity) in (0_u32..).zip(&hardware.vcpus) {
        let is_usable = hotplug.is_none_or(|hotplug| index < hotplug.usable_at_boot);
        content.extend(cpu_interface(index, affinity & AFFINITY, is_usable));
    }
    content.extend([12, 24, 0, 0, 0, 0, 0, 0]);
    content.extend(gic.distributor.start.to_le_bytes());
    content.extend([0, 0, 0, 0, GIC_VERSION, 0, 0, 0]);
    let redistributors = gic.redistributors;
    let too_large = |_| AcpiError::AddressOutOfReach {
        device: "the redistributors",
        address: redistributors.start,
    };
    content.extend([14, 16, 0, 0]);
    content.extend(redistributors.start.to_le_bytes());
    let size = u32::try_from(redistributors.size).map_err(too_large)?;
    content.extend(size.to_le_bytes());
    content.extend(receiver_of_messages(gic.message_controller));
    Ok(content)
}

/// Returns the entry of the part that receives message-signalled interrupts.
fn receiver_of_messages(controller: MessageController) -> Vec<u8> {
    /// Flag: the entry contains the interrupts, which the frame does not have to report itself.
    const HAS_INTERRUPTS: u32 = 1 << 0;
    /// The ID of the only frame.
    const FRAME: u32 = 0;
    let mut entry = Vec::with_capacity(24);
    match controller {
        MessageController::TranslationService { start } => {
            entry.extend([15, 20, 0, 0]);
            entry.extend(TRANSLATION_SERVICE.to_le_bytes());
            entry.extend(start.to_le_bytes());
            entry.extend([0; 4]);
        }
        MessageController::Frame {
            start,
            first_interrupt,
            interrupt_count,
        } => {
            entry.extend([13, 24, 0, 0]);
            entry.extend(FRAME.to_le_bytes());
            entry.extend(start.to_le_bytes());
            entry.extend(HAS_INTERRUPTS.to_le_bytes());
            entry.extend(interrupt_count.to_le_bytes());
            entry.extend(first_interrupt.to_le_bytes());
        }
    }
    entry
}

/// Returns the entry of a vCPU, which the guest can use now or only later. The absent fields are
/// zero: the addresses for older GICs and other methods to start a vCPU, and the interrupts of the
/// performance monitors and the hypervisor mode.
fn cpu_interface(index: u32, affinity: u64, is_usable: bool) -> [u8; 82] {
    /// Flag: the vCPU is usable.
    const ENABLED: u8 = 1 << 0;
    /// Flag: the vCPU can become usable later.
    const ONLINE_CAPABLE: u8 = 1 << 3;
    let mut entry = [0; 82];
    entry[..2].copy_from_slice(&[11, 82]);
    entry[4..8].copy_from_slice(&index.to_le_bytes());
    // The ID in the namespace.
    entry[8..12].copy_from_slice(&index.to_le_bytes());
    entry[12] = if is_usable { ENABLED } else { ONLINE_CAPABLE };
    entry[68..76].copy_from_slice(&affinity.to_le_bytes());
    entry
}
