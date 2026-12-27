//! Tap devices of the host.
//!
//! A tap device is a network interface whose frames a process reads and writes. This crate opens,
//! creates and configures tap devices with the virtio header that the network device of a VM
//! expects. It is separate from that device, because clients of Kiln open tap devices too: the
//! process of a VM can open none for the children of a fork.
#![cfg(target_os = "linux")]
#![deny(unsafe_code)]

mod tap;

pub use tap::{Tap, TapError, UDP_SEGMENTATION};
