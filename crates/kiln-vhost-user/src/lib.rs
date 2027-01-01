//! vhost-user front end, for devices in other processes.
//!
//! vhost-user is a protocol between a VMM (the front end) and a program that implements a virtio
//! device (the back end). The front end presents the device to the guest, and passes the guest
//! memory and the events of the queues to the back end over a Unix socket. The back end then serves
//! the queues by itself: a request of the guest reaches it without a thread of the VMM.
//!
//! Each [`VhostUser`] device has a worker thread of its own, because an exchange of messages can
//! block. The thread does nothing while the back end serves the queues. If the connection breaks,
//! the thread connects again and continues the queues, so a back end can be restarted under a
//! running guest.
//!
//! A back end has access to the whole guest memory, and is trusted with it. It is not trusted with
//! the VMM process: every message is checked, and every wait has a time limit.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod back_end;
mod back_end_socket;
mod connection;
mod device;
mod device_state;
mod error;
mod kinds;
mod memory_table;
mod memory_updates;
mod message;
mod queue_pairs;
mod session;
mod synchronization;
#[cfg(all(target_os = "linux", any(test, feature = "back-end")))]
#[cfg_attr(
    not(test),
    expect(clippy::arithmetic_side_effects, reason = "a test fails by panicking")
)]
mod test_back_end;
mod transfer;

pub use back_end_socket::{BackEndConnector, PassedBackEnd};
pub use device::{MemoryUpdate, VhostUser, VhostUserSettings};
pub use error::BackEndError;
pub use kinds::default_queue_count;
#[cfg(all(target_os = "linux", any(test, feature = "back-end")))]
pub use test_back_end::{Service, StateFault, TestBackEnd};

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
