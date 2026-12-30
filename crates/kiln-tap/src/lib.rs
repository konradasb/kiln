//! Tap devices of the host.
//!
//! A tap device is a network interface whose frames a process reads and writes. This crate opens,
//! creates and configures tap devices with the virtio header that the network device of a VM
//! expects. It is separate from that device, because clients of Kiln open tap devices too: the
//! process of a VM can open none for the children of a fork.
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![deny(unsafe_code)]

mod tap;

pub use tap::{TUN_F_CSUM, TUN_F_TSO_ECN, TUN_F_TSO4, TUN_F_TSO6, Tap, TapError, UDP_SEGMENTATION};
