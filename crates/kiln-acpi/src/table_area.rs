//! The range of guest memory that contains the tables.

use kiln_memory::{GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

use crate::AcpiError;
use crate::root::POINTER_SIZE;

/// The alignment of the tables.
const ALIGNMENT: usize = 16;

/// Places the tables one after another.
#[derive(Debug)]
pub(crate) struct TableArea<'a> {
    /// The guest memory.
    memory: &'a GuestMemory,
    /// The range of the area. The root pointer is at its start.
    area: RamRange,
    /// The size of the used part.
    used: ByteSize,
}

impl<'a> TableArea<'a> {
    /// Returns an area in which only the space of the root pointer is reserved.
    pub(crate) fn new(memory: &'a GuestMemory, area: RamRange) -> Self {
        let used = ByteSize::from_usize(POINTER_SIZE.next_multiple_of(ALIGNMENT));
        Self { memory, area, used }
    }

    /// Writes a table, and returns its address.
    pub(crate) fn add(&mut self, table: &[u8]) -> Result<GuestAddress, AcpiError> {
        let too_large = AcpiError::TooLarge {
            limit: self.area.size.as_u64(),
        };
        let size = ByteSize::from_usize(table.len().next_multiple_of(ALIGNMENT));
        let Some(used) = self
            .used
            .checked_add(size)
            .filter(|used| *used <= self.area.size)
        else {
            return Err(too_large);
        };
        let address = self.area.start.checked_add(self.used).ok_or(too_large)?;
        self.memory.write_bytes(address, table)?;
        self.used = used;
        Ok(address)
    }

    /// Writes the root pointer, and returns its address.
    pub(crate) fn set_root(self, root: &[u8; POINTER_SIZE]) -> Result<GuestAddress, AcpiError> {
        self.memory.write_bytes(self.area.start, root)?;
        Ok(self.area.start)
    }
}
