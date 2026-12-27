//! The vCPUs, their timer, and the firmware interface that starts them.

use super::caches::Caches;
use super::interrupts::private;
use crate::Platform;
use crate::tree::Node;

/// The affinity fields in `MPIDR_EL1`. The other bits are constants and flags.
const AFFINITY: u64 = 0xff_00ff_ffff;

/// Returns the node with the vCPUs and their caches.
pub(super) fn processors(platform: &Platform) -> Node {
    let vcpus = &platform.vcpus;
    let caches = Caches::new(&platform.caches, vcpus.len());
    let node = Node::new("cpus")
        .cells("#address-cells", &[2])
        .cells("#size-cells", &[0]);
    let vcpus = vcpus.iter().map(|affinity| affinity & AFFINITY);
    (0..)
        .zip(vcpus)
        .map(|(index, affinity)| {
            let vcpu = Node::at("cpu", affinity)
                .text("device_type", "cpu")
                .text("compatible", "arm,armv8")
                .text("enable-method", "psci")
                .numbers("reg", &[affinity]);
            caches.describe_vcpu(vcpu, index)
        })
        .chain(caches.shared())
        .fold(node, Node::child)
}

/// Returns the node of PSCI, the firmware interface for starting vCPUs, reset and power-off.
pub(super) fn firmware() -> Node {
    Node::new("psci")
        .texts("compatible", &["arm,psci-1.0", "arm,psci-0.2"])
        .text("method", "hvc")
}

/// Returns the node of the hypervisor. Linux does not need it, but systemd recognises a VM by this
/// node, and otherwise does not start services for VMs.
pub(super) fn hypervisor() -> Node {
    Node::new("hypervisor").text("compatible", "linux,kvm")
}

/// Returns the node of the timer that is part of each vCPU.
pub(super) fn timer() -> Node {
    // In the order of the binding: the secure and the non-secure physical timer, the virtual timer,
    // and the timer of the hypervisor mode.
    let interrupts = [13, 14, 11, 10].map(private);
    Node::new("timer")
        .text("compatible", "arm,armv8-timer")
        .cells("interrupts", interrupts.as_flattened())
        // The timer keeps running while a vCPU is idle, so Linux needs no other timer.
        .flag("always-on")
}
