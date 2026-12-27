//! Driver side of a virtqueue, for tests.

use std::sync::atomic::{Ordering, fence};

use kiln_memory::{GuestMemory, MemoryError};
use kiln_units::GuestAddress;

use crate::descriptor::{DESCRIPTOR_SIZE, UsedElement};
use crate::layout::at;
use crate::{Buffer, Descriptor, QueueLayout, QueueState};

mod device_under_test;

pub use device_under_test::DeviceUnderTest;

/// The driver side of a virtqueue. The driver uses the descriptors in order, without a check that
/// they are free.
#[derive(Debug)]
pub struct Driver {
    /// Guest memory that contains the queue.
    memory: GuestMemory,
    /// Addresses of the parts of the queue.
    layout: QueueLayout,
    /// Index of the next descriptor to use.
    next_descriptor: u16,
    /// Available index: number of chains made available, modulo 2^16.
    available: u16,
    /// Number of used chains taken, modulo 2^16.
    used: u16,
}

impl Driver {
    /// Places a queue with `size` entries at `start`, which must be a multiple of 16. The memory
    /// there must be zero.
    #[must_use]
    pub fn new(memory: &GuestMemory, start: GuestAddress, size: u16) -> Self {
        let after = |start: GuestAddress, bytes: u64| {
            let end = start.as_u64().saturating_add(bytes);
            GuestAddress::new(end.next_multiple_of(16))
        };
        let entries = u64::from(size);
        let available = after(start, entries.saturating_mul(16));
        let used = after(available, entries.saturating_mul(2).saturating_add(6));
        Self {
            memory: memory.clone(),
            layout: QueueLayout {
                size,
                descriptors: start,
                available,
                used,
            },
            next_descriptor: 0,
            available: 0,
            used: 0,
        }
    }

    /// Returns the initial state of the device side.
    #[must_use]
    pub fn queue_state(&self, uses_event_index: bool) -> QueueState {
        QueueState {
            layout: self.layout,
            uses_event_index,
            position: 0,
        }
    }

    /// Makes a chain of these buffers available, and returns its head.
    ///
    /// # Errors
    ///
    /// Fails if the queue is not in RAM.
    pub fn add(&mut self, readable: &[Buffer], writable: &[Buffer]) -> Result<u16, MemoryError> {
        let head = self.next_descriptor;
        let readable = readable.iter().map(|buffer| (buffer, 0));
        let writable = writable
            .iter()
            .map(|buffer| (buffer, Descriptor::IS_WRITABLE));
        let mut buffers = readable.chain(writable).peekable();
        while let Some((buffer, flags)) = buffers.next() {
            let index = self.next_descriptor;
            self.next_descriptor = index.wrapping_add(1) & self.layout.size.wrapping_sub(1);
            let has_next = buffers.peek().map_or(0, |_| Descriptor::HAS_NEXT);
            let descriptor = Descriptor {
                address: buffer.address.as_u64(),
                length: u32::try_from(buffer.size.as_u64()).unwrap_or(u32::MAX),
                flags: flags | has_next,
                next: self.next_descriptor,
            };
            self.write_descriptor(index, &descriptor)?;
        }
        self.make_available(head)?;
        Ok(head)
    }

    /// Writes a descriptor.
    ///
    /// # Errors
    ///
    /// Fails if the descriptor is not in RAM.
    pub fn write_descriptor(&self, index: u16, descriptor: &Descriptor) -> Result<(), MemoryError> {
        let address = at(self.layout.descriptors, index, DESCRIPTOR_SIZE);
        self.memory.write(address, descriptor)
    }

    /// Makes the chain with this head available.
    ///
    /// # Errors
    ///
    /// Fails if the queue is not in RAM.
    pub fn make_available(&mut self, head: u16) -> Result<(), MemoryError> {
        let entry = self.layout.available_entry(self.available);
        self.memory.write(entry, &head)?;
        self.set_available_index(self.available.wrapping_add(1))
    }

    /// Sets the available index.
    ///
    /// # Errors
    ///
    /// Fails if the queue is not in RAM.
    pub fn set_available_index(&mut self, index: u16) -> Result<(), MemoryError> {
        self.available = index;
        let address = self.layout.available_index();
        self.memory.store_release(address, index)
    }

    /// Enables or disables interrupts with the flag of the available ring.
    ///
    /// # Errors
    ///
    /// Fails if the queue is not in RAM.
    pub fn set_wants_interrupts(&self, wants_interrupts: bool) -> Result<(), MemoryError> {
        let address = self.layout.available_flags();
        self.memory
            .store_release(address, u16::from(!wants_interrupts))
    }

    /// Requests an interrupt for the used chain at `position`.
    ///
    /// # Errors
    ///
    /// Fails if the queue is not in RAM.
    pub fn set_used_event(&self, position: u16) -> Result<(), MemoryError> {
        self.memory
            .store_release(self.layout.used_event(), position)
    }

    /// Returns the flags of the used ring, and the position of the available chain for which the
    /// device requests a notification.
    ///
    /// # Errors
    ///
    /// Fails if the queue is not in RAM.
    pub fn device_wants(&self) -> Result<(u16, u16), MemoryError> {
        let flags = self.memory.load_acquire(self.layout.used_flags())?;
        let event = self.memory.load_acquire(self.layout.available_event())?;
        Ok((flags, event))
    }

    /// Returns whether the device requested a notification for the most recently available chain.
    /// The queue must use event indexes.
    ///
    /// # Errors
    ///
    /// Fails if the queue is not in RAM.
    pub fn must_notify(&self) -> Result<bool, MemoryError> {
        // Pairs with the barrier in `Queue::resume_notifications`.
        fence(Ordering::SeqCst);
        let (_, event) = self.device_wants()?;
        Ok(event == self.available.wrapping_sub(1))
    }

    /// Requests an interrupt for the next used chain. Returns whether a used chain is already
    /// present, for which no interrupt may arrive.
    ///
    /// # Errors
    ///
    /// Fails if the queue is not in RAM.
    pub fn ask_for_interrupt(&self) -> Result<bool, MemoryError> {
        self.set_used_event(self.used)?;
        // Pairs with the barrier in `Queue::publish`.
        fence(Ordering::SeqCst);
        let used = self.memory.load_acquire(self.layout.used_index())?;
        Ok(used != self.used)
    }

    /// Takes the used chains. Returns the head and the number of written bytes of each.
    ///
    /// # Errors
    ///
    /// Fails if the queue is not in RAM.
    pub fn take_used(&mut self) -> Result<Vec<(u32, u32)>, MemoryError> {
        let end = self.memory.load_acquire(self.layout.used_index())?;
        let mut used = Vec::new();
        while self.used != end {
            let element: UsedElement = self.memory.read(self.layout.used_entry(self.used))?;
            used.push((element.head, element.written));
            self.used = self.used.wrapping_add(1);
        }
        Ok(used)
    }
}
