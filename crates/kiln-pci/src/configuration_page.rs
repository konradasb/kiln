//! A copy of a configuration space in read-only guest memory.
//!
//! A guest reads hundreds of registers to detect its devices, and each emulated read costs a VM
//! exit of some microseconds. The guest therefore reads a copy of the space, and only its writes
//! reach the function. The copy is always current, because only functions whose space changes on
//! writes alone have one.

use std::sync::{Arc, Mutex, PoisonError};

use kiln_hypervisor::{HypervisorError, ReadOnlyMemoryController};
use kiln_memory::{Backing, GuestMemory, MemoryError, RamRange};
use kiln_units::{ByteSize, GuestAddress};
use thiserror::Error;

use crate::Function;

/// The size of a configuration space in bytes.
const SIZE: usize = 4096;

/// The reason why a page could not be mapped.
#[derive(Debug, Error)]
pub(crate) enum PageError {
    /// The host has no memory for the page.
    #[error(transparent)]
    Memory(#[from] MemoryError),
    /// The hypervisor refused the memory slot.
    #[error(transparent)]
    Hypervisor(#[from] HypervisorError),
}

/// The configuration page of a function. It is unmapped when it is dropped.
#[derive(Debug)]
pub(crate) struct ConfigurationPage {
    /// The content of the page.
    memory: GuestMemory,
    /// The guest address of the page.
    address: GuestAddress,
    /// Maps the page into the guest.
    controller: Arc<dyn ReadOnlyMemoryController>,
    /// Serialises updates. Without it, a thread could overwrite a newer copy with an older one.
    refreshing: Mutex<()>,
}

impl ConfigurationPage {
    /// Maps the configuration space of a function at an address.
    pub(crate) fn new(
        controller: Arc<dyn ReadOnlyMemoryController>,
        address: GuestAddress,
        function: &dyn Function,
    ) -> Result<Self, PageError> {
        Self::with_content(controller, address, &space_of(function))
    }

    /// Maps the configuration space of an empty slot, which has all bits set.
    pub(crate) fn of_empty_slot(
        controller: Arc<dyn ReadOnlyMemoryController>,
        address: GuestAddress,
    ) -> Result<Self, PageError> {
        Self::with_content(controller, address, &[0xff; SIZE])
    }

    /// Maps a page with this content at an address.
    fn with_content(
        controller: Arc<dyn ReadOnlyMemoryController>,
        address: GuestAddress,
        content: &[u8; SIZE],
    ) -> Result<Self, PageError> {
        let range = RamRange {
            start: address,
            size: ByteSize::from_usize(SIZE),
        };
        let page = Self {
            memory: GuestMemory::new(&[range], Backing::Private)?,
            address,
            controller,
            refreshing: Mutex::default(),
        };
        page.memory.write_bytes(address, content)?;
        page.controller.add_read_only_memory(&page.memory)?;
        Ok(page)
    }

    /// Updates the page after a write to the configuration space.
    pub(crate) fn refresh(&self, function: &dyn Function) {
        let _refreshing = self
            .refreshing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let content = space_of(function);
        if let Err(error) = self.memory.write_bytes(self.address, &content) {
            // The write cannot fail, because the memory has the size of the copy.
            log::error!("cannot update a configuration space: {error}");
        }
    }
}

/// Reads the whole configuration space of a function.
fn space_of(function: &dyn Function) -> [u8; SIZE] {
    let mut content = [0; SIZE];
    function.read_configuration(0, &mut content);
    content
}

impl Drop for ConfigurationPage {
    fn drop(&mut self) {
        // The removal can only fail if the mapping did.
        if let Err(error) = self.controller.remove_read_only_memory(&self.memory) {
            log::debug!("cannot take a configuration space away: {error}");
        }
    }
}
