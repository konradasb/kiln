//! Proofs about the descriptor chains of a guest that writes any values to its queue.
//!
//! Each read of guest memory returns any value here. The proofs therefore include a guest that
//! changes its memory between two reads. The proofs of [`QueueLayout`] cover the addresses of the
//! reads.

use std::mem::ManuallyDrop;

use super::*;

/// The size of the queue in the proofs about tables. The proofs do not cover larger tables, for
/// which only the copy is longer.
const SIZE: u16 = 2;

/// The size of the largest indirect table of such a queue in bytes.
const MAX_READ: usize = 32;

/// Stands in for [`GuestMemory::read_bytes`]: the bytes have any value.
fn read_any_bytes(
    _memory: &GuestMemory,
    _address: GuestAddress,
    bytes: &mut [u8],
) -> Result<(), MemoryError> {
    let content: [u8; MAX_READ] = kani::any();
    bytes.copy_from_slice(&content[..bytes.len()]);
    Ok(())
}

/// Stands in for [`GuestMemory::load_acquire`]: the number has any value.
fn load_any_number(_memory: &GuestMemory, _address: GuestAddress) -> Result<u16, MemoryError> {
    Ok(kani::any())
}

/// Stands in for [`GuestMemory::store_release`]: the write succeeds or not.
fn store_number(
    memory: &GuestMemory,
    address: GuestAddress,
    _value: u16,
) -> Result<(), MemoryError> {
    write_bytes(memory, address, &[])
}

/// Stands in for [`GuestMemory::write_bytes`]: the write succeeds or not.
fn write_bytes(
    _memory: &GuestMemory,
    address: GuestAddress,
    _bytes: &[u8],
) -> Result<(), MemoryError> {
    if kani::any() {
        Ok(())
    } else {
        Err(MemoryError::OutOfBounds {
            address,
            size: ByteSize::ZERO,
        })
    }
}

/// Stands in for [`Queue::read_chain`]: the chain is valid or not.
fn read_any_chain(_queue: &mut Queue, head: u16) -> Result<Chain, QueueError> {
    if kani::any() {
        Ok(any_chain())
    } else {
        Err(QueueError::InvalidDescriptor {
            index: head,
            size: SIZE,
        })
    }
}

/// Returns a chain with any head. Its buffers do not matter to the positions of the queue.
fn any_chain() -> Chain {
    Chain {
        head: kani::any(),
        ..Chain::without_buffers()
    }
}

/// Returns any descriptor.
fn any_descriptor() -> Descriptor {
    Descriptor {
        address: kani::any(),
        length: kani::any(),
        flags: kani::any(),
        next: kani::any(),
    }
}

/// Stands in for [`Queue::read_descriptor`]: the descriptor has any value, or does not exist.
fn read_any_descriptor(
    _queue: &Queue,
    _table: Table,
    index: u16,
) -> Result<Descriptor, QueueError> {
    if kani::any() {
        Ok(any_descriptor())
    } else {
        Err(QueueError::InvalidDescriptor { index, size: SIZE })
    }
}

/// Stands in for [`Queue::copy_table`]: the table is valid or not.
fn copy_any_table(_queue: &mut Queue, descriptor: &Descriptor) -> Result<(), QueueError> {
    if kani::any() {
        Ok(())
    } else {
        Err(QueueError::InvalidTable {
            length: descriptor.length,
        })
    }
}

/// Returns a queue of this size, in any state that it can have between two calls.
fn any_queue(size: u16) -> ManuallyDrop<Queue> {
    let queue = Queue {
        // All reads of guest memory are replaced.
        memory: ManuallyDrop::into_inner(GuestMemory::with_any_layout::<0>()),
        layout: QueueLayout {
            size,
            descriptors: kani::any(),
            available: kani::any(),
            used: kani::any(),
        },
        uses_event_index: kani::any(),
        next_available: kani::any(),
        known_available: kani::any(),
        next_used: kani::any(),
        published_used: kani::any(),
        // Lists with enough capacity save the verifier the reallocations.
        spare_buffers: vec![Vec::with_capacity(2)],
        indirect: Vec::with_capacity(SIZE.into()),
    };
    // `Queue::new` and `Queue::continue_at` set all positions to one value. All other changes of
    // the positions keep their order: see `the_available_chains_never_exceed_the_queue` and
    // `the_device_keeps_the_order_of_the_positions`.
    kani::assume(has_valid_positions(&queue));
    ManuallyDrop::new(queue)
}

/// Returns whether the completed chains are among the taken ones, the taken ones among the
/// available ones, and these are at most as many as the queue has entries.
fn has_valid_positions(queue: &Queue) -> bool {
    let completed = queue.next_used.wrapping_sub(queue.published_used);
    let taken = queue.next_available.wrapping_sub(queue.published_used);
    let available = queue.known_available.wrapping_sub(queue.published_used);
    completed <= taken && taken <= available && available <= queue.layout.size
}

/// The number of chains that the guest has made available never exceeds the size of the queue,
/// whatever index it writes. An invalid index has no effect.
#[kani::proof]
#[kani::unwind(3)]
#[kani::stub(GuestMemory::load_acquire, load_any_number)]
fn the_available_chains_never_exceed_the_queue() {
    // `QueueLayout::check` refuses other sizes.
    let size = kani::any_where(|size: &u16| size.is_power_of_two());
    let mut queue = any_queue(size);
    let known = queue.known_available;
    let looked = ManuallyDrop::new(queue.look_for_chains());
    assert!(has_valid_positions(&queue));
    assert!(looked.is_ok() || queue.known_available == known);
    kani::cover!(
        looked.is_ok() && queue.known_available < known,
        "an index that wraps"
    );
    kani::cover!(looked.is_err(), "a refused index");
}

/// The positions stay in order whatever the device does with a queue, also if an access to guest
/// memory fails. The proof returns at most two chains together.
#[kani::proof]
#[kani::unwind(4)]
#[kani::stub(GuestMemory::load_acquire, load_any_number)]
#[kani::stub(GuestMemory::store_release, store_number)]
#[kani::stub(GuestMemory::write_bytes, write_bytes)]
#[kani::stub(Queue::read_chain, read_any_chain)]
fn the_device_keeps_the_order_of_the_positions() {
    // `QueueLayout::check` refuses other sizes.
    let size = kani::any_where(|size: &u16| size.is_power_of_two());
    let mut queue = any_queue(size);
    let has_chain_in_use = queue.next_available != queue.next_used;
    match kani::any() {
        0_u8 => {
            let chain = ManuallyDrop::new(queue.pop());
            kani::cover!(matches!(*chain, Ok(Some(_))), "a taken chain");
        }
        // The caller has a chain, so at least one is in use.
        1 if has_chain_in_use => queue.put_back(any_chain()),
        2 if has_chain_in_use => {
            let completed = ManuallyDrop::new(queue.complete(any_chain(), kani::any()));
            kani::cover!(completed.is_ok(), "a completed chain");
        }
        3 => {
            let published = ManuallyDrop::new(queue.publish());
            kani::cover!(matches!(*published, Ok(true)), "a requested interrupt");
        }
        // The method compares the number of chains with the positions itself.
        _ => {
            let mut chains = Vec::with_capacity(2);
            for _ in 0..kani::any_where(|count: &u8| *count <= 2) {
                chains.push(any_chain());
            }
            let count = chains.len();
            let returned = ManuallyDrop::new(queue.put_back_all(chains));
            kani::cover!(
                returned.is_ok() && has_chain_in_use && count == 2 && queue.state().is_some(),
                "two chains put back"
            );
        }
    }
    assert!(has_valid_positions(&queue));
}

/// A descriptor is read only if its index is in its table.
#[kani::proof]
#[kani::unwind(3)]
#[kani::stub(GuestMemory::read_bytes, read_any_bytes)]
fn every_read_descriptor_is_in_its_table() {
    let mut queue = any_queue(SIZE);
    let count: usize = kani::any_where(|count| *count <= usize::from(SIZE));
    queue.indirect.resize(count, Descriptor::default());
    let index: u16 = kani::any();
    let is_indirect: bool = kani::any();
    let (table, size) = if is_indirect {
        (Table::Indirect, count)
    } else {
        (Table::Queue, SIZE.into())
    };
    let descriptor = ManuallyDrop::new(queue.read_descriptor(table, index));
    assert_eq!(descriptor.is_ok(), usize::from(index) < size);
    kani::cover!(descriptor.is_ok() && is_indirect, "an indirect descriptor");
    kani::cover!(descriptor.is_err() && !is_indirect, "an invalid index");
}

/// An indirect table is copied only if it consists of whole descriptors, and has no more than the
/// queue. Its size in memory therefore has a limit.
#[kani::proof]
#[kani::unwind(3)]
#[kani::stub(GuestMemory::read_bytes, read_any_bytes)]
fn every_copied_table_is_bounded() {
    let mut queue = any_queue(SIZE);
    let descriptor = any_descriptor();
    let copied = ManuallyDrop::new(queue.copy_table(&descriptor));
    if copied.is_ok() {
        let count = queue.indirect.len();
        assert!((1..=usize::from(SIZE)).contains(&count));
        assert_eq!(count as u64 * DESCRIPTOR_SIZE, descriptor.length.into());
        assert!(!descriptor.has(Descriptor::HAS_NEXT));
        kani::cover!(count == SIZE.into(), "the largest table");
    }
    kani::cover!(copied.is_err(), "a refused table");
}

/// Each descriptor adds exactly its own buffer to a chain, or none if the buffer is empty. The
/// device writes only to buffers that the guest marked as writable, which follow all others. The
/// chain has two buffers before, and its length does not matter to the code.
#[kani::proof]
#[kani::unwind(4)]
fn a_descriptor_adds_only_its_own_buffer() {
    let any_buffer = || Buffer {
        address: kani::any(),
        size: kani::any(),
    };
    let mut buffers = Vec::with_capacity(3);
    buffers.extend([any_buffer(), any_buffer()]);
    let mut chain = ManuallyDrop::new(Chain {
        head: kani::any(),
        readable: kani::any_where(|count| *count <= buffers.len()),
        buffers,
    });
    let readable = chain.readable;
    let descriptor = any_descriptor();
    let is_writable = descriptor.has(Descriptor::IS_WRITABLE);

    let added = ManuallyDrop::new(chain.add(&descriptor));
    assert_eq!(added.is_ok(), is_writable || readable == 2);
    if added.is_ok() && descriptor.length > 0 {
        let expected = Buffer {
            address: GuestAddress::new(descriptor.address),
            size: ByteSize::from_bytes(descriptor.length.into()),
        };
        assert_eq!(chain.buffers.get(2), Some(&expected));
        assert_eq!(chain.readable, if is_writable { readable } else { 3 });
        kani::cover!(is_writable, "a writable buffer");
        kani::cover!(!is_writable, "a readable buffer");
    } else {
        assert_eq!(chain.buffers.len(), 2);
        assert_eq!(chain.readable, readable);
    }
}

/// A chain is read in a limited number of steps, whatever descriptors it consists of. An accepted
/// chain has no empty buffer, and a size of less than 4 GiB.
///
/// The queue has one descriptor, so a chain has at most two: an indirect table can add one. The
/// proof does not cover larger queues, for which the loop has more iterations.
#[kani::proof]
#[kani::unwind(3)]
#[kani::stub(Queue::read_descriptor, read_any_descriptor)]
#[kani::stub(Queue::copy_table, copy_any_table)]
fn every_accepted_chain_is_bounded() {
    let mut queue = any_queue(1);
    let chain = ManuallyDrop::new(queue.read_chain(kani::any()));
    let Ok(chain) = &*chain else {
        kani::cover!(true, "a refused chain");
        return;
    };
    assert!(chain.buffers.len() <= 2);
    assert!(chain.readable <= chain.buffers.len());
    let sizes = || chain.buffers.iter().map(|buffer| buffer.size.as_u64());
    assert!(sizes().all(|size| size > 0));
    assert!(sizes().sum::<u64>() <= u32::MAX.into());
    kani::cover!(chain.buffers.is_empty(), "a chain of empty buffers");
    kani::cover!(
        chain.readable == 1 && chain.buffers.len() == 2,
        "a chain with both kinds of buffers"
    );
}
