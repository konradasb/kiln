//! A simulated driver for tests, whose start fails after the first queue.

use std::io::{self, ErrorKind};
use std::os::fd::RawFd;
use std::sync::{Mutex, PoisonError};

use crate::requests::MemoryTable;
use crate::{NO_FILE, RECEIVE};

/// A driver that returns one chain of the receive queue as soon as this queue is attached, and
/// refuses the transmit queue. It changes only its positions, and not the queues.
#[derive(Debug, Default)]
pub(crate) struct SimulatedDriver {
    /// The positions of the receive queue and the transmit queue.
    positions: Mutex<[u16; 2]>,
    /// The guest addresses of the regions of the memory.
    regions: Mutex<Vec<u64>>,
}

impl SimulatedDriver {
    /// Sets the memory of the guest.
    #[expect(clippy::unnecessary_wraps, reason = "a request to the kernel can fail")]
    pub(crate) fn set_memory(&self, memory: &MemoryTable) -> io::Result<()> {
        *self.regions.lock().unwrap_or_else(PoisonError::into_inner) = memory
            .regions()
            .map(|region| region.guest_address)
            .collect();
        Ok(())
    }

    /// Returns the guest addresses of the regions of the memory.
    #[cfg(test)]
    #[cfg(target_os = "linux")]
    pub(crate) fn regions(&self) -> Vec<u64> {
        self.regions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Sets the position of a queue.
    pub(crate) fn set_position(&self, index: u32, position: u16) -> io::Result<()> {
        self.with_position(index, |current| *current = position)
    }

    /// Returns the position of a queue.
    pub(crate) fn position(&self, index: u32) -> io::Result<u16> {
        self.with_position(index, |current| *current)
    }

    /// Attaches a queue to a file, or detaches it.
    pub(crate) fn attach(&self, index: u32, file: RawFd) -> io::Result<()> {
        match (index, file) {
            (_, NO_FILE) => Ok(()),
            (RECEIVE, _) => self.with_position(index, |current| *current = current.wrapping_add(1)),
            _ => Err(ErrorKind::InvalidInput.into()),
        }
    }

    /// Calls a function with the position of a queue.
    fn with_position<T>(&self, index: u32, function: impl FnOnce(&mut u16) -> T) -> io::Result<T> {
        let mut positions = self
            .positions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let index = usize::try_from(index).map_err(io::Error::other)?;
        let position = positions.get_mut(index).ok_or(ErrorKind::InvalidInput)?;
        Ok(function(position))
    }
}
