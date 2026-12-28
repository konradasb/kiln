//! MSI-X: the table in which the guest configures the interrupts of a device.
//!
//! Each vector is an [`Interrupt`], which is connected while the vector is enabled and not masked.
//! A device therefore never reads the table. If the device raises the interrupt of a masked vector,
//! it remains pending until the guest unmasks it, as the PCI specification requires.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_hypervisor::InterruptMessage;
use kiln_interrupts::{Interrupt, InterruptError, InterruptRouter, InterruptSignal};
use serde::{Deserialize, Serialize};

use crate::Slot;

/// The size of a table entry in bytes.
const VECTOR_SIZE: usize = 16;

/// The writable bits of the control register.
pub const MSIX_CONTROL_WRITABLE: u16 = ENABLED | ALL_MASKED;

/// The control bit that enables MSI-X.
const ENABLED: u16 = 1 << 15;

/// The control bit that masks all vectors.
const ALL_MASKED: u16 = 1 << 14;

/// The bit of a vector's control register that masks the vector.
const VECTOR_MASKED: u32 = 1 << 0;

/// The saved MSI-X state of a device.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MsixState {
    /// Whether MSI-X is enabled.
    is_enabled: bool,
    /// Whether the control register masks all vectors.
    is_masked: bool,
    /// The vectors.
    vectors: Vec<VectorState>,
}

/// The saved state of a vector.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VectorState {
    /// The message address.
    address: u64,
    /// The message data.
    data: u32,
    /// Whether the vector is masked.
    is_masked: bool,
    /// Whether an interrupt is pending.
    is_pending: bool,
}

impl MsixState {
    /// The maximum number of vectors of a device.
    pub const MAX_VECTORS: usize = 2048;

    /// Returns the state after a reset. The number of vectors is limited to between 1 and
    /// [`Self::MAX_VECTORS`].
    #[must_use]
    pub fn new(vector_count: usize) -> Self {
        let vector = VectorState {
            address: 0,
            data: 0,
            is_masked: true,
            is_pending: false,
        };
        Self {
            is_enabled: false,
            is_masked: false,
            vectors: vec![vector; vector_count.clamp(1, Self::MAX_VECTORS)],
        }
    }

    /// Returns the number of vectors.
    #[must_use]
    pub fn vector_count(&self) -> usize {
        self.vectors.len()
    }
}

/// The MSI-X table and control register of a device.
#[derive(Debug)]
pub struct Msix {
    /// The state, which the guest changes.
    table: Mutex<Table>,
}

/// The state that the guest changes.
#[derive(Debug)]
struct Table {
    /// Whether MSI-X is enabled.
    is_enabled: bool,
    /// Whether the control register masks all vectors.
    is_masked: bool,
    /// The vectors.
    vectors: Vec<Vector>,
}

/// A vector.
#[derive(Debug)]
struct Vector {
    /// The message, as written by the guest.
    message: InterruptMessage,
    /// Whether the vector is masked.
    is_masked: bool,
    /// Raises the interrupt.
    interrupt: Interrupt,
}

impl Msix {
    /// Returns the MSI-X of the device in a slot, with this state.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor refuses.
    pub fn new(
        router: &Arc<InterruptRouter>,
        slot: Slot,
        state: &MsixState,
    ) -> Result<Self, InterruptError> {
        // The state can come from an untrusted snapshot.
        let vectors = state.vectors.iter().take(MsixState::MAX_VECTORS);
        let vectors = vectors.map(|vector| Vector::new(router, slot, vector));
        let mut table = Table {
            is_enabled: state.is_enabled,
            is_masked: state.is_masked,
            vectors: vectors.collect(),
        };
        table.update_all()?;
        Ok(Self {
            table: Mutex::new(table),
        })
    }

    /// Returns the state for a snapshot. The device must not signal a vector concurrently.
    #[must_use]
    pub fn state(&self) -> MsixState {
        let table = self.table();
        MsixState {
            is_enabled: table.is_enabled,
            is_masked: table.is_masked,
            vectors: table.vectors.iter().map(Vector::state).collect(),
        }
    }

    /// Returns the signal that raises the interrupt of a vector, or `None` if the vector does not
    /// exist.
    #[must_use]
    pub fn signal(&self, vector: usize) -> Option<InterruptSignal> {
        let table = self.table();
        let vector = table.vectors.get(vector);
        vector.map(|vector| vector.interrupt.signal())
    }

    /// Returns the value of the control register, which is in the configuration space.
    #[must_use]
    pub fn control(&self) -> u16 {
        let table = self.table();
        let last = table.vectors.len().saturating_sub(1);
        // The conversion cannot fail, because there are at most 2048 vectors.
        let mut control = u16::try_from(last).unwrap_or(0);
        if table.is_enabled {
            control |= ENABLED;
        }
        if table.is_masked {
            control |= ALL_MASKED;
        }
        control
    }

    /// Returns the body of the MSI-X capability. Both offsets are relative to the BAR and must be
    /// multiples of 8.
    #[must_use]
    pub fn capability(&self, table_offset: u32, pending_offset: u32) -> [u8; 10] {
        let mut body = [0; 10];
        let (control, offsets) = body.split_at_mut(2);
        control.copy_from_slice(&self.control().to_le_bytes());
        let (table, pending) = offsets.split_at_mut(4);
        // The lowest three bits select the BAR, which is BAR 0.
        table.copy_from_slice(&table_offset.to_le_bytes());
        pending.copy_from_slice(&pending_offset.to_le_bytes());
        body
    }

    /// Writes the control register.
    pub fn set_control(&self, value: u16) {
        let mut table = self.table();
        let was_enabled = table.is_enabled;
        table.is_enabled = value & ENABLED != 0;
        table.is_masked = value & ALL_MASKED != 0;
        if table.is_enabled && !was_enabled {
            // Interrupts that were signalled while MSI-X was disabled are dropped.
            for vector in &table.vectors {
                vector.interrupt.forget_pending();
            }
        }
        report(table.update_all());
    }

    /// Reads from the table. The caller sets all bits of `data` in advance. They remain set unless
    /// the access covers exactly one or two registers.
    pub fn read_table(&self, offset: u64, data: &mut [u8]) {
        let table = self.table();
        let registers = registers(offset, data.len());
        for (register, bytes) in registers.zip(data.as_chunks_mut::<4>().0) {
            if let Some(vector) = table.vectors.get(register.vector) {
                *bytes = vector.read(register.offset).to_le_bytes();
            }
        }
    }

    /// Writes to the table. The write is ignored unless it covers exactly one or two registers.
    pub fn write_table(&self, offset: u64, data: &[u8]) {
        let mut table = self.table();
        let is_on = table.is_on();
        let registers = registers(offset, data.len());
        for (register, bytes) in registers.zip(data.as_chunks::<4>().0) {
            if let Some(vector) = table.vectors.get_mut(register.vector) {
                vector.write(register.offset, u32::from_le_bytes(*bytes));
                report(vector.update(is_on));
            }
        }
    }

    /// Reads from the pending bit array, which has one bit for each vector.
    pub fn read_pending(&self, offset: u64, data: &mut [u8]) {
        let table = self.table();
        let first = usize::try_from(offset).unwrap_or(usize::MAX);
        let vectors = table.vectors.chunks(8).skip(first);
        data.fill(0);
        for (byte, vectors) in data.iter_mut().zip(vectors) {
            *byte = vectors.iter().rev().fold(0, |bits, vector| {
                bits << 1 | u8::from(vector.interrupt.is_pending())
            });
        }
    }

    /// Locks the state. The lock cannot be poisoned, because no code panics while it holds the
    /// lock.
    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Table {
    /// Returns whether vectors that are not masked individually can raise interrupts.
    fn is_on(&self) -> bool {
        self.is_enabled && !self.is_masked
    }

    /// Connects or disconnects the interrupts of all vectors according to the state.
    fn update_all(&mut self) -> Result<(), InterruptError> {
        let is_on = self.is_on();
        let mut connected = Vec::with_capacity(self.vectors.len());
        for vector in &mut self.vectors {
            if is_on && !vector.is_masked {
                connected.push((&vector.interrupt, vector.message));
            } else {
                vector.interrupt.disconnect()?;
            }
        }
        Interrupt::connect_all(&connected)
    }
}

impl Vector {
    /// Returns a vector with this state, which is not connected yet.
    fn new(router: &Arc<InterruptRouter>, slot: Slot, state: &VectorState) -> Self {
        let interrupt = Interrupt::new(router);
        if state.is_pending {
            interrupt.trigger();
        }
        Self {
            message: InterruptMessage {
                address: state.address,
                data: state.data,
                device_id: slot.requester_id().into(),
            },
            is_masked: state.is_masked,
            interrupt,
        }
    }

    /// Returns the state for a snapshot.
    fn state(&self) -> VectorState {
        VectorState {
            address: self.message.address,
            data: self.message.data,
            is_masked: self.is_masked,
            is_pending: self.interrupt.is_pending(),
        }
    }

    /// Connects or disconnects the interrupt according to the state.
    fn update(&mut self, is_on: bool) -> Result<(), InterruptError> {
        if is_on && !self.is_masked {
            self.interrupt.connect(self.message)
        } else {
            self.interrupt.disconnect()
        }
    }

    /// Reads a register of the vector.
    fn read(&self, offset: RegisterOffset) -> u32 {
        let [a0, a1, a2, a3, a4, a5, a6, a7] = self.message.address.to_le_bytes();
        match offset {
            RegisterOffset::LowerAddress => u32::from_le_bytes([a0, a1, a2, a3]),
            RegisterOffset::UpperAddress => u32::from_le_bytes([a4, a5, a6, a7]),
            RegisterOffset::Data => self.message.data,
            RegisterOffset::Control => u32::from(self.is_masked),
        }
    }

    /// Writes a register of the vector.
    fn write(&mut self, offset: RegisterOffset, value: u32) {
        let address = self.message.address;
        match offset {
            RegisterOffset::LowerAddress => {
                self.message.address = address & !u64::from(u32::MAX) | u64::from(value & !0b11);
            }
            RegisterOffset::UpperAddress => {
                self.message.address = address & u64::from(u32::MAX) | u64::from(value) << 32;
            }
            RegisterOffset::Data => self.message.data = value,
            RegisterOffset::Control => self.is_masked = value & VECTOR_MASKED != 0,
        }
    }
}

/// The position of a register in the table.
struct Register {
    /// The index of the vector.
    vector: usize,
    /// The register of the vector.
    offset: RegisterOffset,
}

/// A register of a vector.
#[derive(Clone, Copy)]
enum RegisterOffset {
    /// The lower half of the message address.
    LowerAddress,
    /// The upper half of the message address.
    UpperAddress,
    /// The message data.
    Data,
    /// The vector control register, which has the mask bit.
    Control,
}

/// Returns the registers that an access covers. Returns none unless the access covers exactly one
/// or two registers.
fn registers(offset: u64, length: usize) -> impl Iterator<Item = Register> {
    let is_whole = matches!(length, 4 | 8) && offset.is_multiple_of(4);
    let count = if is_whole { length / 4 } else { 0 };
    let first = usize::try_from(offset).unwrap_or(usize::MAX);
    let offsets = (first..usize::MAX).step_by(4).take(count);
    offsets.map(|offset| Register {
        vector: offset / VECTOR_SIZE,
        offset: match offset % VECTOR_SIZE {
            0..4 => RegisterOffset::LowerAddress,
            4..8 => RegisterOffset::UpperAddress,
            8..12 => RegisterOffset::Data,
            _ => RegisterOffset::Control,
        },
    })
}

/// Logs an error of the host. The guest cannot cause it, and has no way to handle it.
fn report(result: Result<(), InterruptError>) {
    if let Err(error) = result {
        log::error!("cannot change an MSI-X vector: {error}");
    }
}

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests;
