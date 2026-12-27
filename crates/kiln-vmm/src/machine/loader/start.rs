//! The end of the start of a guest, which releases the memory of the program code.

use std::time::{Duration, Instant};

/// The duration of a start on a busy host. The memory of the start is released afterwards.
const START: Duration = Duration::from_secs(2);

/// The start of a guest.
pub(in crate::machine) struct Start {
    /// The time at which the guest has probably booted.
    pub(super) end: Instant,
}

impl Start {
    /// Returns a start that begins now.
    pub(in crate::machine) fn begin() -> Self {
        Self {
            end: Instant::now() + START,
        }
    }
}

/// Releases the memory of the program code that a running guest does not need.
pub(super) fn release_program_memory() {
    if let Err(error) = kiln_program_memory::unmap_unused() {
        log::debug!("cannot release the memory of the program code: {error}");
    }
}
