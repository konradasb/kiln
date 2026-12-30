//! Interrupt delivery: messages, MSI routes and a userspace I/O APIC.
//!
//! The guest programs an interrupt message for each interrupt, through the I/O APIC or through the
//! MSI-X table of a PCI device. A device raises an interrupt with an [`InterruptSignal`], from any
//! thread. Kiln then passes the message to KVM. If a back end outside this process raises the
//! interrupt, KVM instead watches an eventfd, and has a route from the eventfd to the message. This
//! crate maintains these routes.
//!
//! A masked interrupt has no message. A device does not check the mask: its interrupt remains
//! pending, and is delivered as soon as the guest unmasks it.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod interrupt;
#[cfg(target_arch = "x86_64")]
mod io_apic;
mod level;
mod line;
#[cfg(any(test, target_arch = "aarch64"))]
mod pin_signal;
#[cfg(any(test, feature = "recording"))]
mod recording_controller;
mod router;
mod signal;

pub use interrupt::Interrupt;
#[cfg(target_arch = "x86_64")]
pub use io_apic::{IoApic, IoApicState, LineState};
pub use level::{LevelInterruptController, LevelSource};
#[cfg(any(test, target_arch = "aarch64"))]
pub use pin_signal::PinSignal;
#[cfg(any(test, feature = "recording"))]
pub use recording_controller::RecordingController;
pub use router::{InterruptError, InterruptRouter};
pub use signal::InterruptSignal;
