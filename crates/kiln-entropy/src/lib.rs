//! virtio-rng device.
//!
//! The device provides random bytes from the host's kernel. A guest that was just restored or
//! forked needs them most, because its own random number generator is in the same state as that of
//! its siblings.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

use std::io;
use std::sync::Arc;

use kiln_event_loop::Worker;
use kiln_memory::GuestMemory;
use kiln_random::fill_now;
use kiln_units::ByteSize;
use kiln_virtio::{Chain, Device, DeviceKind, QueueError, Session, SessionRunner};

/// The maximum number of requests in flight. Linux uses one.
const QUEUE_SIZE: u16 = 64;

/// The number of requests that are processed before other tasks run.
const REQUESTS_AT_ONCE: usize = 16;

/// The maximum size of a response. A device may return fewer bytes than requested, and Linux
/// requests about 64. The limit bounds the work that one request causes on the host.
const MAX_ANSWER_SIZE: usize = 4096;

/// A virtio-rng device.
#[derive(Debug)]
pub struct Entropy {
    /// Runs the task of the queue.
    runner: SessionRunner,
}

impl Entropy {
    /// Returns a device whose queue is processed by `worker`.
    #[must_use]
    pub fn new(worker: Arc<Worker>) -> Self {
        let runner = SessionRunner::new(worker);
        Self { runner }
    }
}

impl Device for Entropy {
    fn kind(&self) -> DeviceKind {
        DeviceKind::Entropy
    }

    fn queue_sizes(&self) -> &[u16] {
        &[QUEUE_SIZE]
    }

    fn runner(&self) -> &SessionRunner {
        &self.runner
    }

    fn start(&self, session: Session) -> io::Result<()> {
        self.runner
            .start_answering(self.kind(), session, REQUESTS_AT_ONCE, answer)
    }
}

/// Writes random bytes to the buffers of a request. Returns the number of bytes.
fn answer(memory: &GuestMemory, chain: &Chain) -> Result<u32, QueueError> {
    let mut bytes = [0; MAX_ANSWER_SIZE];
    let wanted = chain.writable().size().as_usize().min(bytes.len());
    let bytes = bytes.get_mut(..wanted).unwrap_or_default();
    // This fails only shortly after the boot of the host. The guest then receives no bytes.
    let mut rest: &[u8] = match fill_now(bytes) {
        Ok(()) => bytes,
        Err(_) => &[],
    };
    let count = rest.len();
    let mut writable = chain.writable();
    for part in writable.take(ByteSize::from_usize(count))?.parts() {
        // The parts have `count` bytes in total, so the split always succeeds.
        let Some((front, others)) = rest.split_at_checked(part.size.as_usize()) else {
            break;
        };
        memory.write_bytes(part.address, front)?;
        rest = others;
    }

    // `count` is at most `MAX_ANSWER_SIZE`.
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests;
