//! Passthrough of PCI devices of the host: a guest controls a device with its own driver, and the
//! device accesses the guest memory without the host.
//!
//! The guest uses a device of the host with its own driver. VFIO in the host kernel gives Kiln
//! control of the device, and the IOMMU restricts the device to the memory of the guest. Kiln
//! filters the configuration space, maps the registers into the guest, and connects the interrupts
//! with KVM. It takes no part in the transfer of data.
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod bar_space;
mod configuration;
mod dma_space;
mod error;
mod function;
mod host_function;
mod interrupts;
#[cfg(test)]
#[cfg(target_os = "linux")]
mod model;
mod pin_interrupt;
mod requests;
mod vfio_function;

pub use bar_space::BarSpace;
pub use dma_space::{AttachedDevice, DmaMemoryController, DmaSpace, PeerMemoryController};
pub use error::PassthroughError;
pub use function::{GuestSide, PassedThroughFunction};
pub use host_function::{HostFunction, InterruptKind, RegisterArea, Registers};
pub use pin_interrupt::PinConnection;
pub use vfio_function::VfioFunction;

/// The size of a page, the smallest unit that can be mapped.
const PAGE_SIZE: u64 = 4096;
