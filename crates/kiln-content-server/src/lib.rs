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
//! # Untrusted VM processes
//!
//! A client is a VM process, which a guest can have taken over. An invalid message ends the
//! connection with a [`ServerError`], and does not affect other VMs. The servers also limit the
//! memory, the open files and the connections that one process can use. The caller has to do the
//! rest:
//!
//! - **Create one socket for each VM** if a VM must not read the content of others. A process that
//!   can connect to a socket can request every memory or image that the function `open` returns,
//!   and `open` does not know which VM asks. Several servers can share an [`Image`](disk::Image).
//! - **Run each VM as its own user,** for example in a jail, so that it cannot open the files of
//!   the server for writing.
//! - **Limit the number of processes of each VM** if it is forkable. The limit of connections
//!   applies to each process, and does not apply to one that is not visible in the PID namespace of
//!   the server.
//! - **Allow the server enough open files.** Each connection uses three, and one to a memory server
//!   also uses the files of at most 64 chunks.
#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

pub mod disk;
pub mod memory;

mod cancellation;
mod connection;
mod connection_log;
mod error;
mod fetch_queue;
mod fetch_threads;
#[cfg(test)]
mod gate;
mod listener;
mod message_limit;
mod process_limit;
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
