//! The device side of a split virtqueue.
//!
//! The guest makes descriptor chains available, and the device returns each chain after use. A
//! device processes a queue in three steps:
//!
//! 1. Take chains with [`Queue::pop`], and return each with [`Queue::complete`], in any order.
//! 2. Publish the completed chains with [`Queue::publish`], which returns whether the guest
//!    requested an interrupt.
//! 3. Request a notification with [`Queue::resume_notifications`]. If more chains have become
//!    available in the meantime, start again.
//!
//! Each chain is returned exactly once, because [`Queue::complete`], [`Queue::put_back`] and
//! [`Queue::put_back_all`] consume it. A queue at rest has therefore returned as many chains as it
//! took, and a snapshot needs only a single position.

use std::sync::atomic::Ordering;

use kiln_units::{ByteSize, GuestAddress};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zerocopy::IntoBytes;

use crate::descriptor::{DESCRIPTOR_SIZE, Descriptor, UsedElement};
use crate::layout::at;
use crate::memory::{GuestMemory, MemoryError, fence};
use crate::{Buffer, Chain, QueueLayout};

/// Flag with which the guest disables interrupts, and the device disables notifications.
const DO_NOT_DISTURB: u16 = 1;

/// Violation of the virtqueue protocol by the guest. The device needs a reset.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum QueueError {
    /// The size is not a power of two.
    #[error("invalid queue size {size}: must be a power of two")]
    InvalidSize {
        /// Size of the queue.
        size: u16,
    },
    /// A part of the queue is misaligned.
    #[error("queue address {address} is not a multiple of {alignment}")]
    Misaligned {
        /// Address of the part.
        address: GuestAddress,
        /// Required alignment in bytes.
        alignment: u64,
    },
    /// The available index decreased, or exceeds the size of the queue.
    #[error("invalid change of the available index from {from} to {to}")]
    InvalidAvailableIndex {
        /// Previous available index.
        from: u16,
        /// New available index.
        to: u16,
    },
    /// A descriptor index is outside its table.
    #[error("descriptor index {index} is outside a table of {size} descriptors")]
    InvalidDescriptor {
        /// Index of the descriptor.
        index: u16,
        /// Size of the table.
        size: u16,
    },
    /// A chain has more descriptors than the queue, and may be cyclic.
    #[error("a chain has more than {size} descriptors")]
    ChainTooLong {
        /// Size of the queue.
        size: u16,
    },
    /// The total size of the buffers does not fit into 32 bits.
    #[error("the buffers of a chain have a total size of 4 GiB or more")]
    ChainTooLarge,
    /// A device-readable buffer follows a device-writable buffer.
    #[error("a device-readable buffer follows a device-writable buffer")]
    ReadableAfterWritable,
    /// An indirect descriptor table has an invalid size or position.
    #[error("invalid indirect descriptor table of {length} bytes")]
    InvalidTable {
        /// Size of the table in bytes.
        length: u32,
    },
    /// The buffers of a chain are too small for the request.
    #[error("the buffers of a chain have {size}, but {needed} are required")]
    BuffersTooShort {
        /// Required size.
        needed: ByteSize,
        /// Actual size.
        size: ByteSize,
    },
    /// An address provided by the guest is not in RAM.
    #[error(transparent)]
    Memory(#[from] MemoryError),
}

/// State of a queue at rest.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QueueState {
    /// Size of the queue, and addresses of its parts.
    pub layout: QueueLayout,
    /// Whether the driver accepted `VIRTIO_F_EVENT_IDX`. Without the feature, flags enable and
    /// disable all notifications and interrupts of the queue.
    pub uses_event_index: bool,
    /// Number of chains taken and returned, modulo 2^16.
    pub position: u16,
}

/// The device side of a queue.
#[derive(Debug)]
pub struct Queue {
    /// Guest memory with the queue and its buffers.
    memory: GuestMemory,
    /// Size of the queue, and addresses of its parts.
    layout: QueueLayout,
    /// Whether the driver accepted `VIRTIO_F_EVENT_IDX`.
    uses_event_index: bool,
    /// Position of the next chain to take.
    next_available: u16,
    /// Last known available index.
    known_available: u16,
    /// Position of the next chain to return.
    next_used: u16,
    /// Used index last published to the guest.
    published_used: u16,
    /// Buffer lists of completed chains, kept for reuse.
    spare_buffers: Vec<Vec<Buffer>>,
    /// Copy of the last indirect table. A single copy of the whole table is faster than one for
    /// each descriptor.
    indirect: Vec<Descriptor>,
}

impl Queue {
    /// Returns a queue in this state. The queue may already contain chains without a pending
    /// notification, so the device must check it before it waits.
    ///
    /// # Errors
    ///
    /// Fails if the size or an address of the queue is invalid.
    pub fn new(memory: GuestMemory, state: &QueueState) -> Result<Self, QueueError> {
        state.layout.check(&memory)?;
        Ok(Self {
            memory,
            layout: state.layout,
            uses_event_index: state.uses_event_index,
            next_available: state.position,
            known_available: state.position,
            next_used: state.position,
            published_used: state.position,
            spare_buffers: Vec::new(),
            indirect: Vec::new(),
        })
    }

    /// Returns the state, or `None` if a chain is still in use or a completed chain is unpublished.
    #[must_use]
    pub fn state(&self) -> Option<QueueState> {
        (self.next_available == self.published_used).then_some(QueueState {
            layout: self.layout,
            uses_event_index: self.uses_event_index,
            position: self.published_used,
        })
    }

    /// Continues at this position, up to which another implementation of the device has returned
    /// all chains. The queue must be at rest.
    pub fn continue_at(&mut self, position: u16) {
        self.next_available = position;
        self.known_available = position;
        self.next_used = position;
        self.published_used = position;
    }

    /// Returns the position up to which another implementation of the device has returned chains,
    /// according to the used ring in guest memory. The position does not imply that the device has
    /// returned the chains in order.
    ///
    /// # Errors
    ///
    /// Fails if the queue is no longer in RAM.
    pub fn returned_position(&self) -> Result<u16, QueueError> {
        Ok(self.memory.load_acquire(self.layout.used_index())?)
    }

    /// Returns the number of descriptors, which is also the maximum number of chains.
    #[must_use]
    pub fn size(&self) -> u16 {
        self.layout.size
    }

    /// Returns the guest memory with the buffers.
    #[must_use]
    pub fn memory(&self) -> &GuestMemory {
        &self.memory
    }

    /// Takes the next available chain, if any. The number of chains taken and not yet published
    /// never exceeds the size of the queue.
    ///
    /// # Errors
    ///
    /// Fails if the guest violated the protocol.
    pub fn pop(&mut self) -> Result<Option<Chain>, QueueError> {
        if self.next_available == self.known_available {
            self.look_for_chains()?;
            if self.next_available == self.known_available {
                return Ok(None);
            }
        }
        let entry = self.layout.available_entry(self.next_available);
        // `load_acquire` compiles to less code than the general copy of `read`, which is rarely in
        // the cache after a wakeup.
        let head = self.memory.load_acquire(entry)?;
        let chain = self.read_chain(head)?;
        self.next_available = self.next_available.wrapping_add(1);
        Ok(Some(chain))
    }

    /// Returns the most recently taken chain unused, so that the next [`Self::pop`] takes it again.
    /// No other chain may have been completed or put back since.
    pub fn put_back(&mut self, chain: Chain) {
        self.next_available = self.next_available.wrapping_sub(1);
        self.keep_list(chain);
    }

    /// Returns all chains in use unused, so that the next session of the device takes them again,
    /// possibly in another process. `chains` must be all chains that are in use, and the completed
    /// ones must be published. Otherwise, the queue stays as it is, and is not at rest.
    ///
    /// Chains that the guest made available later may already be complete, but a queue at rest has
    /// only one position. This method therefore changes the order of the chains: it writes their
    /// heads to the last entries of the available ring before the position, and moves the position
    /// back. The device has taken all of these entries. The guest does not read them, and does not
    /// reuse them before the chains are complete.
    ///
    /// # Errors
    ///
    /// Fails if the queue is no longer in RAM.
    pub fn put_back_all(&mut self, chains: Vec<Chain>) -> Result<(), QueueError> {
        let in_use = self.next_available.wrapping_sub(self.next_used);
        if usize::from(in_use) != chains.len() || self.unpublished_count() != 0 {
            return Ok(());
        }
        let positions = (0..in_use).map(|number| self.next_used.wrapping_add(number));
        for (position, chain) in positions.zip(&chains) {
            let entry = self.layout.available_entry(position);
            self.memory.store_release(entry, chain.head)?;
        }
        self.next_available = self.next_used;
        for chain in chains {
            self.keep_list(chain);
        }
        Ok(())
    }

    /// Returns a chain after the device wrote `written` bytes to it. The guest sees the chain after
    /// the next [`Self::publish`].
    ///
    /// # Errors
    ///
    /// Fails if the queue is no longer in RAM.
    pub fn complete(&mut self, chain: Chain, written: u32) -> Result<(), QueueError> {
        let element = UsedElement {
            head: chain.head.into(),
            written,
        };
        let entry = self.layout.used_entry(self.next_used);
        self.memory.write(entry, &element)?;
        self.next_used = self.next_used.wrapping_add(1);
        self.keep_list(chain);
        Ok(())
    }

    /// Keeps the buffer list of a chain for reuse.
    fn keep_list(&mut self, chain: Chain) {
        let mut buffers = chain.buffers;
        buffers.clear();
        self.spare_buffers.push(buffers);
    }

    /// Publishes all completed chains to the guest. Returns whether the guest requested an
    /// interrupt for them.
    ///
    /// # Errors
    ///
    /// Fails if the queue is no longer in RAM.
    #[must_use = "the guest may wait for an interrupt"]
    pub fn publish(&mut self) -> Result<bool, QueueError> {
        let count = self.unpublished_count();
        if count == 0 {
            return Ok(false);
        }
        let index = self.layout.used_index();
        self.memory.store_release(index, self.next_used)?;
        self.published_used = self.next_used;
        // The guest writes its interrupt request and then reads the used index. The device writes
        // the used index and then reads the interrupt request. A full barrier on both sides
        // guarantees that at least one side sees the write of the other.
        fence(Ordering::SeqCst);
        if !self.uses_event_index {
            let flags = self.memory.load_acquire(self.layout.available_flags())?;
            return Ok(flags & DO_NOT_DISTURB == 0);
        }
        // The guest requests an interrupt for the chain at position `wanted`. Check whether it is
        // among the last `count` chains.
        let wanted = self.memory.load_acquire(self.layout.used_event())?;
        let since_wanted = self.next_used.wrapping_sub(wanted).wrapping_sub(1);
        Ok(since_wanted < count)
    }

    /// Returns the number of completed chains that are not published yet.
    #[must_use]
    pub fn unpublished_count(&self) -> u16 {
        self.next_used.wrapping_sub(self.published_used)
    }

    /// Disables notifications of new chains while the device polls the queue.
    ///
    /// # Errors
    ///
    /// Fails if the queue is no longer in RAM.
    pub fn pause_notifications(&mut self) -> Result<(), QueueError> {
        // With event indexes, the guest notifies only of the requested chain, so nothing needs to
        // be disabled.
        if !self.uses_event_index {
            let flags = self.layout.used_flags();
            self.memory.store_release(flags, DO_NOT_DISTURB)?;
        }
        Ok(())
    }

    /// Requests a notification for the next chain. Returns whether a chain is already available,
    /// for which the guest sends no notification.
    ///
    /// # Errors
    ///
    /// Fails if the guest violated the protocol.
    #[must_use = "the guest does not notify of chains that are there already"]
    pub fn resume_notifications(&mut self) -> Result<bool, QueueError> {
        self.ask_for_chain(self.next_available)
    }

    /// Returns the current available index, for [`Self::ask_for_chain`].
    ///
    /// # Errors
    ///
    /// Fails if the guest violated the protocol.
    pub fn end(&mut self) -> Result<u16, QueueError> {
        self.look_for_chains()?;
        Ok(self.known_available)
    }

    /// Requests a notification for the chain at `position`, a previous result of [`Self::end`].
    /// Returns whether that chain is already available, in which case the guest sends no
    /// notification.
    ///
    /// # Errors
    ///
    /// Fails if the guest violated the protocol.
    #[must_use = "the guest does not notify of chains that are there already"]
    pub fn ask_for_chain(&mut self, position: u16) -> Result<bool, QueueError> {
        if self.uses_event_index {
            let event = self.layout.available_event();
            self.memory.store_release(event, position)?;
        } else {
            self.memory.store_release(self.layout.used_flags(), 0)?;
        }
        // As in `publish`, with the roles of device and guest exchanged.
        fence(Ordering::SeqCst);
        self.look_for_chains()?;
        Ok(position != self.known_available)
    }

    /// Reads the available index. The index must not decrease, and the number of chains not yet
    /// returned to the guest cannot exceed the size of the queue.
    fn look_for_chains(&mut self) -> Result<(), QueueError> {
        let available = self.memory.load_acquire(self.layout.available_index())?;
        let known = self.known_available.wrapping_sub(self.published_used);
        let outstanding = available.wrapping_sub(self.published_used);
        if outstanding < known || outstanding > self.layout.size {
            return Err(QueueError::InvalidAvailableIndex {
                from: self.known_available,
                to: available,
            });
        }
        self.known_available = available;
        Ok(())
    }

    /// Reads and validates the descriptors of a chain.
    fn read_chain(&mut self, head: u16) -> Result<Chain, QueueError> {
        let size = self.layout.size;
        let mut chain = Chain {
            head,
            buffers: self.spare_buffers.pop().unwrap_or_default(),
            readable: 0,
        };
        let mut table = Table::Queue;
        let mut total = 0_u32;
        let mut index = head;
        // One more iteration than the queue has entries, for the descriptor of an indirect table.
        for _ in 0..=size {
            let descriptor = self.read_descriptor(table, index)?;
            if descriptor.has(Descriptor::IS_TABLE) {
                // An indirect table cannot refer to another one.
                if table == Table::Indirect {
                    return Err(QueueError::InvalidTable {
                        length: descriptor.length,
                    });
                }
                self.copy_table(&descriptor)?;
                table = Table::Indirect;
                index = 0;
                continue;
            }
            total = total
                .checked_add(descriptor.length)
                .ok_or(QueueError::ChainTooLarge)?;
            chain.add(&descriptor)?;
            if !descriptor.has(Descriptor::HAS_NEXT) {
                return Ok(chain);
            }
            index = descriptor.next;
        }
        Err(QueueError::ChainTooLong { size })
    }

    /// Returns a descriptor of a table.
    fn read_descriptor(&self, table: Table, index: u16) -> Result<Descriptor, QueueError> {
        let invalid = |size| QueueError::InvalidDescriptor { index, size };
        if table == Table::Indirect {
            let descriptor = self.indirect.get(usize::from(index));
            // The table has at most as many descriptors as the queue.
            let size = u16::try_from(self.indirect.len()).unwrap_or(u16::MAX);
            return descriptor.copied().ok_or_else(|| invalid(size));
        }
        if index >= self.layout.size {
            return Err(invalid(self.layout.size));
        }
        let address = at(self.layout.descriptors, index, DESCRIPTOR_SIZE);
        Ok(self.memory.read(address)?)
    }

    /// Copies the indirect table to which a descriptor refers. This descriptor must be the last of
    /// its chain in the table of the queue.
    fn copy_table(&mut self, descriptor: &Descriptor) -> Result<(), QueueError> {
        let length = u64::from(descriptor.length);
        let size = usize::try_from(length / DESCRIPTOR_SIZE).unwrap_or(usize::MAX);
        if size == 0
            || size > usize::from(self.layout.size)
            || !length.is_multiple_of(DESCRIPTOR_SIZE)
            || descriptor.has(Descriptor::HAS_NEXT)
        {
            return Err(QueueError::InvalidTable {
                length: descriptor.length,
            });
        }
        self.indirect.resize(size, Descriptor::default());
        let address = GuestAddress::new(descriptor.address);
        let table = self.indirect.as_mut_bytes();
        Ok(self.memory.read_bytes(address, table)?)
    }
}

impl Chain {
    /// Appends the buffer of a descriptor, unless the buffer is empty.
    fn add(&mut self, descriptor: &Descriptor) -> Result<(), QueueError> {
        let is_writable = descriptor.has(Descriptor::IS_WRITABLE);
        let has_writable = self.buffers.len() > self.readable;
        if has_writable && !is_writable {
            return Err(QueueError::ReadableAfterWritable);
        }
        if descriptor.length > 0 {
            self.buffers.push(Buffer {
                address: GuestAddress::new(descriptor.address),
                size: ByteSize::from_bytes(descriptor.length.into()),
            });
            if !is_writable {
                self.readable = self.buffers.len();
            }
        }
        Ok(())
    }
}

/// The descriptor table that contains the next descriptor of a chain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Table {
    /// The table of the queue.
    Queue,
    /// The copy of the indirect table.
    Indirect,
}

#[cfg(kani)]
mod proofs;

// The model in `tests/notification_model` includes this file without its unit tests.
#[cfg(test)]
#[cfg(not(loom))]
mod tests;
