//! PCI bus: configuration space, BARs and MSI-X.
//!
//! There is one bus with 31 devices, each with one function. The guest reaches their configuration
//! space through memory (ECAM), and their registers in the range that it gave them, their BAR. PC
//! firmware reaches the configuration space only through I/O ports, which exist for guests with
//! firmware.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod bus;
mod configuration;
mod configuration_access;
mod configuration_page;
mod msix;
#[cfg(any(test, feature = "shown-memory"))]
mod shown_memory;

pub use bus::{BAR_COUNT, BarRanges, BarWindow, Function, PciBus, PciError, Slot};
pub use configuration::{BarWidth, CapabilityId, Configuration, Identity};
pub use configuration_access::{ConfigurationMemory, ConfigurationPorts};
pub use msix::{MSIX_CONTROL_WRITABLE, Msix, MsixState, VectorState};
#[cfg(any(test, feature = "shown-memory"))]
pub use shown_memory::ShownMemory;
