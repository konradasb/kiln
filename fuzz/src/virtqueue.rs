//! A virtqueue without a device.

use std::collections::VecDeque;

use arbitrary::Arbitrary;
use kiln_units::{ByteSize, GuestAddress};
use kiln_virtio::{Buffer, Chain, Descriptor, Driver, Queue};

use crate::kept_memory::KeptMemory;

/// The queue size.
const SIZE: u16 = 8;

/// The size of the RAM.
const RAM: ByteSize = ByteSize::from_kib(64);

/// The index of the first descriptor of the indirect table, relative to the table of the queue.
const TABLE: u16 = 128;

/// The address of the indirect table.
const TABLE_ADDRESS: u64 = 16 * 128;

/// A queue, and the actions on it.
#[derive(Arbitrary, Debug)]
struct Input {
    /// Whether `VIRTIO_F_EVENT_IDX` is negotiated.
    uses_event_index: bool,
    /// The actions.
    steps: Vec<Step>,
}

/// The length of a buffer.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Length {
    /// The length of a table with this many descriptors, or of a small buffer.
    Descriptors(u8),
    /// A length close to the maximum.
    Largest(u8),
    /// An arbitrary length.
    Any(u32),
}

impl Length {
    /// Returns the length.
    fn value(self) -> u32 {
        match self {
            Self::Descriptors(count) => u32::from(count) * 16,
            Self::Largest(distance) => u32::MAX - u32::from(distance),
            Self::Any(length) => length,
        }
    }
}

/// An action of the guest or the device.
#[derive(Arbitrary, Debug)]
enum Step {
    /// The guest writes a number to an arbitrary position in or near the queue.
    Write {
        /// The position, in units of the size of the number.
        position: u8,
        /// The number.
        value: u16,
    },
    /// The guest writes a descriptor of the queue, or of a table after the queue.
    WriteDescriptor {
        /// The descriptor index.
        index: u8,
        /// The address of the buffer or the table.
        address: u16,
        /// The length.
        length: Length,
        /// The flags.
        flags: u8,
        /// The index of the next descriptor.
        next: u8,
    },
    /// The guest makes the chain with this head available.
    MakeAvailable(u8),
    /// The guest adds a valid chain of an arbitrary size.
    AddChain {
        /// The device-readable buffers.
        readable: Vec<Length>,
        /// The device-writable buffers.
        writable: Vec<Length>,
    },
    /// The guest sets the available index.
    SetAvailable(u16),
    /// The device takes a chain.
    Take,
    /// The device returns the last chain to the available ring.
    PutBack,
    /// The device completes its oldest chain.
    Complete {
        /// The reported number of written bytes.
        written: u32,
    },
    /// The device publishes the completed chains.
    Publish,
    /// The device enables notifications.
    ResumeNotifications,
    /// The device disables notifications.
    PauseNotifications,
    /// The guest makes a chain with an indirect table available.
    AddTable {
        /// The index of the descriptor that refers to the table.
        head: u8,
        /// The buffers of the chain, and whether each one is device-writable.
        buffers: Vec<(Length, bool)>,
    },
}

/// Runs a guest that writes arbitrary values to its queue while a device uses the queue. Every
/// chain that the device receives is valid.
pub fn virtqueue(data: &[u8]) {
    let Some(input) = crate::input::<Input>(data) else {
        return;
    };
    let memory = KeptMemory::new(RAM);
    let mut driver = Driver::new(&memory, GuestAddress::new(0), SIZE);
    let state = driver.queue_state(input.uses_event_index);
    let mut queue = Queue::new(memory.clone(), &state).unwrap();
    let mut taken = VecDeque::new();
    for step in input.steps {
        match step {
            Step::Write { position, value } => {
                let address = GuestAddress::new(u64::from(position) * 2);
                memory.write(address, &value).unwrap();
            }
            Step::WriteDescriptor {
                index,
                address,
                length,
                flags,
                next,
            } => {
                let descriptor = Descriptor {
                    address: address.into(),
                    length: length.value(),
                    flags: u16::from(flags % 8),
                    next: u16::from(next % 10),
                };
                driver.write_descriptor(index.into(), &descriptor).unwrap();
            }
            Step::MakeAvailable(head) => driver.make_available(u16::from(head % 10)).unwrap(),
            Step::AddChain { readable, writable } => {
                let (readable, writable) = (buffers(&readable), buffers(&writable));
                if !readable.is_empty() || !writable.is_empty() {
                    driver.add(&readable, &writable).unwrap();
                }
            }
            Step::AddTable { head, buffers } => add_table(&mut driver, head, &buffers),
            Step::SetAvailable(index) => driver.set_available_index(index).unwrap(),
            Step::Take => {
                // This fails after the guest has violated the protocol, and then always.
                if let Ok(Some(chain)) = queue.pop() {
                    check_chain(&chain);
                    taken.push_back(chain);
                }
            }
            Step::PutBack => {
                if let Some(chain) = taken.pop_back() {
                    queue.put_back(chain);
                }
            }
            Step::Complete { written } => {
                if let Some(chain) = taken.pop_front() {
                    let _ = queue.complete(chain, written);
                }
            }
            Step::Publish => drop(queue.publish()),
            Step::ResumeNotifications => drop(queue.resume_notifications()),
            Step::PauseNotifications => drop(queue.pause_notifications()),
        }
        assert!(
            taken.len() <= SIZE.into(),
            "the device received a chain twice"
        );
        if !taken.is_empty() {
            assert!(queue.state().is_none(), "the state omits a chain in flight");
        }
    }
}

/// Makes a chain available whose only descriptor in the queue refers to a table with these buffers.
/// The table can have one buffer more than the queue permits.
fn add_table(driver: &mut Driver, head: u8, buffers: &[(Length, bool)]) {
    let buffers = &buffers[..buffers.len().min(usize::from(SIZE) + 1)];
    let count = u16::try_from(buffers.len()).unwrap();
    for (index, (length, is_writable)) in (0..).zip(buffers) {
        let mut flags = 0;
        if index + 1 < count {
            flags |= Descriptor::HAS_NEXT;
        }
        if *is_writable {
            flags |= Descriptor::IS_WRITABLE;
        }
        let descriptor = Descriptor {
            address: 0x1000,
            length: length.value(),
            flags,
            next: index + 1,
        };
        driver.write_descriptor(TABLE + index, &descriptor).unwrap();
    }
    let head = u16::from(head) % SIZE;
    let descriptor = Descriptor {
        address: TABLE_ADDRESS,
        length: u32::from(count) * 16,
        flags: Descriptor::IS_TABLE,
        next: 0,
    };
    driver.write_descriptor(head, &descriptor).unwrap();
    driver.make_available(head).unwrap();
}

/// Returns buffers with these lengths.
fn buffers(lengths: &[Length]) -> Vec<Buffer> {
    let buffers = lengths.iter().map(|length| Buffer {
        address: GuestAddress::new(0x1000),
        size: ByteSize::from_bytes(length.value().into()),
    });
    buffers.collect()
}

/// Checks the invariants on which every device relies.
fn check_chain(chain: &Chain) {
    let buffers: Vec<_> = chain
        .readable()
        .parts()
        .chain(chain.writable().parts())
        .collect();
    assert!(buffers.len() <= SIZE.into());
    assert!(buffers.iter().all(|buffer| buffer.size > ByteSize::ZERO));
    let (readable, writable) = (chain.readable().size(), chain.writable().size());
    let size = readable.checked_add(writable).unwrap();
    assert!(size.as_u64() <= u32::MAX.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Detects tables that the queue always refuses.
    #[test]
    fn a_device_receives_the_buffers_of_a_table() {
        let memory = KeptMemory::new(RAM);
        let mut driver = Driver::new(&memory, GuestAddress::new(0), SIZE);
        let mut queue = Queue::new(memory.clone(), &driver.queue_state(false)).unwrap();
        let buffers = [(Length::Any(3), false), (Length::Descriptors(1), true)];
        add_table(&mut driver, 5, &buffers);
        let chain = queue.pop().unwrap().unwrap();
        check_chain(&chain);
        assert_eq!(chain.readable().size(), ByteSize::from_bytes(3));
        assert_eq!(chain.writable().size(), ByteSize::from_bytes(16));
    }
}
