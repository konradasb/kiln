//! A separate network namespace for each test.
#![expect(unsafe_code, reason = "a thread leaves the network of the others")]

use std::process::Command;

use rustix::thread::{UnshareFlags, unshare_unsafe};

/// The MTU of the tap device.
pub(crate) const MTU: &str = "1400";

/// Moves this thread to a new network namespace with a tap device, which has this address and
/// prefix length. The namespace ends with its last thread, process and socket.
pub(crate) fn enter_with_tap(tap: &str, address: &str) {
    enter();
    ip(&["tuntap", "add", tap, "mode", "tap", "vnet_hdr"]);
    ip(&["address", "add", address, "dev", tap]);
    ip(&["link", "set", tap, "mtu", MTU, "up"]);
}

/// Moves this thread to a new, empty network namespace.
pub(crate) fn enter() {
    // SAFETY: Only the network of this thread changes. Files, which would be
    // unsafe, stay shared.
    unsafe { unshare_unsafe(UnshareFlags::NEWNET) }.unwrap();
}

/// Runs `ip` in the network namespace of this thread.
pub(crate) fn ip(arguments: &[&str]) {
    // A process inherits the network namespace of the thread that starts it.
    let status = Command::new("ip").args(arguments).status().unwrap();
    assert!(status.success(), "ip {arguments:?}: {status}");
}
