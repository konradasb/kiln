//! The `io_uring` instances of the disks.

#[expect(
    unsafe_code,
    reason = "no safe library creates a ring in another process"
)]
mod disk_ring;
mod entry;
#[expect(unsafe_code, reason = "shares memory with the kernel")]
mod kernel_queues;
#[expect(unsafe_code, reason = "forks the process")]
mod ring_server;
#[expect(unsafe_code, reason = "calls the kernel for a ring of another process")]
mod ring_supply;

pub(crate) use entry::Entry;
pub(crate) use kernel_queues::{KernelQueues, MAX_HINTS};
pub use ring_supply::RingSupply;
