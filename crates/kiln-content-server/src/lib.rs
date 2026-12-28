//! Library for memory servers and disk servers, which supply the content of a VM on demand.
//!
//! A VM can start before its content is on the host. Kiln then requests each part from a server
//! when the guest first accesses it:
//!
//! - a [memory server](memory) supplies the memory of a restored VM;
//! - a [disk server](disk) supplies the image of a disk.
//!
//! This crate implements both servers, except for the function that fetches the content, for
//! example from object storage. The documents `docs/memory-server-protocol.md` and
//! `docs/disk-server-protocol.md` specify the protocols.
//!
//! The servers use threads, and no async runtime. Each connection has one thread, and fetches run
//! in further threads. A [`Cancellation`] ends a server, and tells a fetch that its result is no
//! longer needed.
//!
//! A client is a VM process, which a guest can have taken over. An invalid message ends the
//! connection with a [`ServerError`], and does not affect other VMs.
#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

pub mod disk;
pub mod memory;

mod cancellation;
mod connection;
mod error;
mod fetch_queue;
mod fetch_threads;
#[cfg(test)]
mod gate;
mod listener;
mod read_only;
mod runs;
mod signal;
#[cfg(test)]
mod simulated_vm;

pub use cancellation::Cancellation;
pub use error::{ServerError, SourceError};
pub use listener::Listener;

use std::num::NonZeroUsize;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The default number of concurrent fetches. The compiler checks that it is not zero.
const DEFAULT_PARALLEL: NonZeroUsize = NonZeroUsize::new(16).unwrap();

/// Locks a mutex. A function of the caller can panic while a lock is held, but every state that a
/// lock protects is valid at that point.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
