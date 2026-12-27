//! The interrupt controller, and the references to its interrupts.

use super::{device, phandle};
use crate::InterruptControllerAddresses;
use crate::tree::Node;

/// Returns the node of the `GICv3`, which contains the node of its translation service (ITS).
pub(super) fn controller(addresses: &InterruptControllerAddresses) -> Node {
    let InterruptControllerAddresses {
        distributor,
        redistributors,
        translation_service,
    } = addresses;
    let translation = device("msi-controller", &["arm,gic-v3-its"], *translation_service)
        .flag("msi-controller")
        .cells("#msi-cells", &[1])
        .cells("phandle", &[phandle::TRANSLATION_SERVICE]);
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
        .child(translation)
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
