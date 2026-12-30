//! Copy-on-write copies of the memory in another process, for the children of a fork.
//!
//! On Linux, a child inherits the memory with the rest of the process. On macOS, a process that was
//! forked from that of a VM cannot create a VM. Another process creates the children, and receives
//! the memory as rights of the Mach kernel.

use std::io;

use kiln_fork::port_channel::SendRight;

use super::{GuestMemory, MemoryState, Region};
use crate::MemoryError;

/// Copies of all regions of a guest memory with the content at one moment.
#[derive(Debug)]
pub struct SentMemory {
    /// The right to each copy, in the order of the regions.
    pub rights: Vec<SendRight>,
    /// Whether parts of the memory are mapped from files, which can become unreadable.
    pub is_mapped_from_files: bool,
}

impl GuestMemory {
    /// Returns copies of the current content for another process. Later writes to this memory do
    /// not appear in them. The guest must not run during the call.
    ///
    /// # Errors
    ///
    /// Fails if some of the content is lost, if the memory is in a file, or if the host has too
    /// little memory.
    pub fn copies_to_send(&self) -> Result<SentMemory, MemoryError> {
        let rights = self.shared.regions.iter().map(|region| {
            let right = region.mapping.right_to_copy();
            right.map_err(|source| failed("copy", region, source))
        });
        let rights = rights.collect::<Result<_, _>>()?;
        // A page that was lost before the copy contains zeros in it.
        self.check_content()?;
        Ok(SentMemory {
            rights,
            is_mapped_from_files: self.state() == MemoryState::Mapped,
        })
    }

    /// Replaces the content of this memory by the copies. The layout must be that of the copied
    /// memory. Forked processes inherit the content copy-on-write.
    ///
    /// # Errors
    ///
    /// Fails if the number or the size of the copies does not match the layout, or if the memory is
    /// in a file. The content is then undefined.
    pub fn replace_with_copies(&self, sent: &SentMemory) -> Result<(), MemoryError> {
        let regions = &self.shared.regions;
        for (index, region) in regions.iter().enumerate() {
            let copy = sent.rights.get(index).ok_or(io::ErrorKind::InvalidData);
            let copy = copy.map_err(io::Error::from);
            let replaced = copy.and_then(|copy| region.mapping.replace_with_copy(copy));
            let replaced = replaced.and_then(|()| {
                if sent.is_mapped_from_files {
                    region.mapping.watch_for_losses()?;
                }
                Ok(())
            });
            replaced.map_err(|source| failed("map a copy", region, source))?;
        }
        if sent.is_mapped_from_files {
            self.declare_withheld();
        }
        Ok(())
    }

    /// Excludes the memory from all processes that this process forks from now on. A fork would
    /// otherwise have to protect each page that the guest has written.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the operation.
    ///
    /// # Safety
    ///
    /// A process that is forked afterwards must neither access the memory nor drop the last
    /// `GuestMemory` that refers to it, as with [`Self::exclude_from_forks`].
    pub unsafe fn keep_from_forks(&self) -> Result<(), MemoryError> {
        self.shared.regions.iter().try_for_each(|region| {
            let kept = region.mapping.keep_from_forks();
            kept.map_err(|source| failed("exclude from forks", region, source))
        })
    }
}

/// Returns the error for an operation on a region.
fn failed(action: &'static str, region: &Region, source: io::Error) -> MemoryError {
    MemoryError::Host {
        action,
        size: region.range.size,
        source,
    }
}

#[cfg(test)]
mod tests;
