//! virtio core: virtqueues, device model and PCI transport.
//!
//! A device has two halves. [`PciTransport`] is the front end: it implements the registers and is
//! attached to the PCI bus. A [`Device`] is the back end: it owns the queues while a driver uses
//! the device, and returns them when it is stopped. A queue in use can therefore be neither
//! reconfigured nor saved.
//!
//! The guest writes the queues and registers, and can change them at any time. Values in guest
//! memory are copied before validation, and only the copy is used.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod active_queue;
mod chain;
mod coalescing;
mod descriptor;
mod device;
#[cfg(any(test, feature = "driver"))]
mod device_under_test;
#[cfg(any(test, feature = "driver"))]
mod driver;
mod driver_signal;
mod front_end;
mod layout;
mod memory;
pub mod network_queues;
mod pci_transport;
mod polling;
mod queue;
mod returning_queues;
mod session_runner;
mod synchronization;
mod waiting_devices;

pub use active_queue::ActiveQueue;
pub use chain::{Buffer, Buffers, Chain};
pub use coalescing::{Coalescing, Hold};
pub use descriptor::Descriptor;
pub use device::{Device, DeviceKind, Session, SessionOrigin, features, read_registers};
#[cfg(any(test, feature = "driver"))]
pub use device_under_test::DeviceUnderTest;
#[cfg(any(test, feature = "driver"))]
pub use driver::Driver;
pub use driver_signal::DriverSignal;
pub use front_end::FrontEndState;
pub use kiln_interrupts::InterruptError;
pub use layout::QueueLayout;
pub use pci_transport::{
    PausedTransport, PausingTransport, PciTransport, PciTransportState, TransportError,
    TransportHost,
};
pub use polling::AdaptivePolling;
pub use queue::{Queue, QueueError, QueueState};
pub use returning_queues::ReturningQueues;
pub use session_runner::SessionRunner;
pub use waiting_devices::WaitingDevices;
