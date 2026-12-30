//! The interrupt controller, and the references to its interrupts.

use super::{device, phandle};
use crate::tree::Node;
use crate::{InterruptControllerAddresses, MessageController};

/// Returns the node of the `GICv3`, which contains the node of its message controller.
pub(super) fn controller(addresses: &InterruptControllerAddresses) -> Node {
    let InterruptControllerAddresses {
        distributor,
        redistributors,
        message_controller,
    } = addresses;
    Node::at("interrupt-controller", distributor.start)
        .text("compatible", "arm,gic-v3")
        .numbers(
            "reg",
            &[
                distributor.start,
                distributor.size,
                redistributors.start,
                redistributors.size,
            ],
        )
        .flag("interrupt-controller")
        .cells("#interrupt-cells", &[3])
        .cells("#address-cells", &[2])
        .cells("#size-cells", &[2])
        .flag("ranges")
        .cells("phandle", &[phandle::INTERRUPT_CONTROLLER])
        .child(receiver_of_messages(*message_controller))
}

/// Returns the node of the part that receives message-signalled interrupts.
fn receiver_of_messages(controller: MessageController) -> Node {
    let node = match controller {
        MessageController::TranslationService(registers) => {
            device("msi-controller", &["arm,gic-v3-its"], registers).cells("#msi-cells", &[1])
        }
        MessageController::Frame {
            registers,
            first_interrupt,
            interrupt_count,
        } => device("msi-controller", &["arm,gic-v2m-frame"], registers)
            .cells("arm,msi-base-spi", &[first_interrupt.into()])
            .cells("arm,msi-num-spis", &[interrupt_count.into()]),
    };
    node.flag("msi-controller")
        .cells("phandle", &[phandle::MESSAGE_CONTROLLER])
}

/// Returns the reference to an edge-triggered shared interrupt.
pub(super) fn shared(interrupt: u32) -> [u32; 3] {
    /// The type of a shared interrupt.
    const SHARED: u32 = 0;
    /// The trigger: a rising edge.
    const RISING_EDGE: u32 = 1;
    [SHARED, interrupt, RISING_EDGE]
}

/// Returns the reference to a level-triggered interrupt that is private to each vCPU.
pub(super) fn private(interrupt: u32) -> [u32; 3] {
    /// The type of a private interrupt.
    const PRIVATE: u32 = 1;
    /// The trigger: a high level.
    const HIGH_LEVEL: u32 = 4;
    [PRIVATE, interrupt, HIGH_LEVEL]
}
