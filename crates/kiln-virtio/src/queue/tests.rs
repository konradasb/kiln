//! Tests of the queue with a driver, and with guests that violate the protocol.

use std::collections::BTreeSet;
use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

use kiln_memory::{Backing, RamRange};
use proptest::prelude::*;

use super::*;
use crate::Driver;

/// Returns 64 KiB of RAM.
fn memory() -> GuestMemory {
    let ram = RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_kib(64),
    };
    GuestMemory::new(&[ram], Backing::Memfd).unwrap()
}

fn buffer(address: u64, size: u64) -> Buffer {
    Buffer {
        address: GuestAddress::new(address),
        size: ByteSize::from_bytes(size),
    }
}

/// Returns both sides of a queue with eight entries.
fn queue(uses_event_index: bool) -> (Driver, Queue) {
    let memory = memory();
    let driver = Driver::new(&memory, GuestAddress::new(0x1000), 8);
    let queue = Queue::new(memory, &driver.queue_state(uses_event_index)).unwrap();
    (driver, queue)
}

/// Takes a chain and completes it.
fn use_one(queue: &mut Queue) {
    let chain = queue.pop().unwrap().unwrap();
    queue.complete(chain, 0).unwrap();
}

#[test]
fn chains_can_be_completed_in_any_order() {
    let (mut driver, mut queue) = queue(false);
    let readable = [buffer(0x4000, 16), buffer(0x5000, 0), buffer(0x6000, 8)];
    let first = driver.add(&readable, &[buffer(0x7000, 512)]).unwrap();
    let second = driver.add(&[], &[buffer(0x8000, 1)]).unwrap();

    let chain = queue.pop().unwrap().unwrap();
    // The empty buffer is omitted.
    let parts: Vec<_> = chain.readable().parts().collect();
    assert_eq!(parts, [readable[0], readable[2]]);
    assert_eq!(chain.writable().size(), ByteSize::from_bytes(512));
    let other = queue.pop().unwrap().unwrap();
    assert!(queue.pop().unwrap().is_none());

    queue.complete(other, 1).unwrap();
    queue.complete(chain, 512).unwrap();
    assert_eq!(driver.take_used().unwrap(), []);
    assert!(queue.publish().unwrap());
    let expected = [(second.into(), 1), (first.into(), 512)];
    assert_eq!(driver.take_used().unwrap(), expected);
}

#[test]
fn a_queue_works_after_its_indexes_wrap_around() {
    let (mut driver, mut queue) = queue(true);
    for _ in 0..70_000 {
        let head = driver.add(&[buffer(0x4000, 1)], &[]).unwrap();
        use_one(&mut queue);
        let _ = queue.publish().unwrap();
        assert_eq!(driver.take_used().unwrap(), [(head.into(), 0)]);
    }
    assert_eq!(queue.state().unwrap().position, 4464);
}

#[test]
fn only_a_queue_at_rest_has_a_state() {
    let (mut driver, mut queue) = queue(false);
    driver.add(&[buffer(0x4000, 1)], &[]).unwrap();
    let head = driver.add(&[buffer(0x5000, 1)], &[]).unwrap();
    let chain = queue.pop().unwrap().unwrap();
    assert!(queue.state().is_none());
    queue.complete(chain, 0).unwrap();
    assert!(queue.state().is_none());
    let _ = queue.publish().unwrap();
    let state = queue.state().unwrap();
    // The restored queue finds the second chain without a notification.
    let mut restored = Queue::new(queue.memory().clone(), &state).unwrap();
    use_one(&mut restored);
    let _ = restored.publish().unwrap();
    assert_eq!(driver.take_used().unwrap()[1], (head.into(), 0));
}

#[test]
fn another_session_takes_open_chains_again() {
    let (mut driver, mut queue) = queue(false);
    let heads: Vec<u32> = (0..6)
        .map(|number| driver.add(&[buffer(0x4000 + number, 1)], &[]).unwrap())
        .map(u32::from)
        .collect();
    let mut chains: Vec<_> = (0..5).map(|_| queue.pop().unwrap().unwrap()).collect();
    for index in [3, 1] {
        queue.complete(chains.remove(index), 0).unwrap();
    }
    let _ = queue.publish().unwrap();
    assert_eq!(driver.take_used().unwrap(), [(heads[3], 0), (heads[1], 0)]);
    queue.put_back_all(chains).unwrap();
    let state = queue.state().unwrap();
    assert_eq!(state.position, 2);

    // The open chains come first, and then the one that was never taken.
    let mut next = Queue::new(queue.memory().clone(), &state).unwrap();
    for queue in [&mut queue, &mut next] {
        let chains: Vec<_> = (0..4).map(|_| queue.pop().unwrap().unwrap()).collect();
        let taken: Vec<u32> = chains.iter().map(|chain| chain.head.into()).collect();
        assert_eq!(taken, [heads[0], heads[2], heads[4], heads[5]]);
        assert!(queue.pop().unwrap().is_none());
    }
}

#[test]
fn a_queue_with_a_missing_chain_is_not_at_rest() {
    let (mut driver, mut queue) = queue(false);
    for address in [0x4000, 0x5000] {
        driver.add(&[buffer(address, 1)], &[]).unwrap();
    }
    let first = queue.pop().unwrap().unwrap();
    let second = queue.pop().unwrap().unwrap();
    queue.put_back_all(vec![first]).unwrap();
    assert!(queue.state().is_none());
    // Neither is one with an unpublished chain.
    queue.complete(second, 0).unwrap();
    queue.put_back_all(Vec::new()).unwrap();
    assert!(queue.state().is_none());
}

#[test]
fn an_open_chain_is_validated_again() {
    let (mut driver, mut queue) = queue(false);
    let head = driver.add(&[buffer(0x4000, 1)], &[]).unwrap();
    let chain = queue.pop().unwrap().unwrap();
    queue.put_back_all(vec![chain]).unwrap();
    let state = queue.state().unwrap();
    let entry = state.layout.available_entry(0);
    for invalid in [8, u16::MAX] {
        queue.memory().store_release(entry, invalid).unwrap();
        let mut next = Queue::new(queue.memory().clone(), &state).unwrap();
        let error = next.pop().unwrap_err();
        let expected =
            matches!(error, QueueError::InvalidDescriptor { index, size: 8 } if index == invalid);
        assert!(expected, "{error}");
    }
    queue.memory().store_release(entry, head).unwrap();
    let outside = Descriptor {
        address: 0x4000,
        length: 1,
        flags: Descriptor::HAS_NEXT,
        next: 8,
    };
    driver.write_descriptor(head, &outside).unwrap();
    let mut next = Queue::new(queue.memory().clone(), &state).unwrap();
    next.pop().unwrap_err();
}

#[test]
fn flags_disable_interrupts_and_notifications() {
    let (mut driver, mut queue) = queue(false);
    assert!(!queue.publish().unwrap());
    driver.set_wants_interrupts(false).unwrap();
    driver.add(&[buffer(0x4000, 1)], &[]).unwrap();
    queue.pause_notifications().unwrap();
    assert_eq!(driver.device_wants().unwrap().0, 1);
    // A chain is already available, so the device must not wait.
    assert!(queue.resume_notifications().unwrap());
    assert_eq!(driver.device_wants().unwrap().0, 0);
    use_one(&mut queue);
    assert!(!queue.publish().unwrap());
    assert!(!queue.resume_notifications().unwrap());
}

#[test]
fn event_indexes_select_the_chain_to_signal() {
    let (mut driver, mut queue) = queue(true);
    // The guest requests an interrupt for the third chain.
    driver.set_used_event(2).unwrap();
    for _ in 0..5 {
        driver.add(&[buffer(0x4000, 1)], &[]).unwrap();
    }
    use_one(&mut queue);
    use_one(&mut queue);
    assert!(!queue.publish().unwrap());
    use_one(&mut queue);
    use_one(&mut queue);
    assert!(queue.publish().unwrap());
    use_one(&mut queue);
    assert!(!queue.publish().unwrap());
    assert!(!queue.resume_notifications().unwrap());
    // The device requests a notification for the sixth chain.
    assert_eq!(driver.device_wants().unwrap(), (0, 5));
}

#[test]
fn a_chain_can_use_an_indirect_table() {
    let (mut driver, mut queue) = queue(false);
    let memory = queue.memory().clone();
    let entry = |address, flags, next| Descriptor {
        address,
        length: 4,
        flags,
        next,
    };
    let table = [
        entry(0x4000, Descriptor::HAS_NEXT, 2),
        entry(0xdead, 0, 0),
        entry(0x5000, Descriptor::IS_WRITABLE, 0),
    ];
    memory.write(GuestAddress::new(0x9000), &table).unwrap();
    let mut descriptor = Descriptor {
        address: 0x9000,
        length: 48,
        flags: Descriptor::IS_TABLE,
        next: 0,
    };
    driver.write_descriptor(3, &descriptor).unwrap();
    driver.make_available(3).unwrap();
    let chain = queue.pop().unwrap().unwrap();
    assert_eq!(chain.buffers, [buffer(0x4000, 4), buffer(0x5000, 4)]);
    assert_eq!((chain.head, chain.readable), (3, 1));
    queue.complete(chain, 4).unwrap();

    // The longest table has as many descriptors as the queue.
    descriptor.length = 128;
    driver.write_descriptor(3, &descriptor).unwrap();
    driver.make_available(3).unwrap();
    let chain = queue.pop().unwrap().unwrap();
    assert_eq!(chain.buffers.len(), 2);
    queue.complete(chain, 0).unwrap();

    // Tables that are empty, of a partial descriptor, too long, or not in the last descriptor.
    for (length, flags) in [(0, 0), (40, 0), (144, 0), (48, Descriptor::HAS_NEXT)] {
        descriptor.length = length;
        descriptor.flags = Descriptor::IS_TABLE | flags;
        driver.write_descriptor(3, &descriptor).unwrap();
        driver.make_available(3).unwrap();
        let refused = queue.pop().unwrap_err();
        assert!(
            matches!(refused, QueueError::InvalidTable { .. }),
            "{refused}"
        );
    }
}

/// Length, flags and next index of a descriptor.
type LengthFlagsNext = (u32, u16, u16);

#[test]
fn invalid_chains_are_refused() {
    let next = Descriptor::HAS_NEXT;
    let writable = Descriptor::IS_WRITABLE;
    let cases: [(&[LengthFlagsNext], &str); 5] = [
        (&[(1, next, 0)], "a chain has more than 8 descriptors"),
        (
            &[(1, next, 8)],
            "descriptor index 8 is outside a table of 8 descriptors",
        ),
        (
            &[(1, next | writable, 1), (1, 0, 0)],
            "a device-readable buffer follows a device-writable buffer",
        ),
        (
            &[(u32::MAX, next, 1), (1, 0, 0)],
            "the buffers of a chain have a total size of 4 GiB or more",
        ),
        // The indirect table is the table of the queue, so it contains another indirect table.
        (
            &[(16, Descriptor::IS_TABLE, 0)],
            "invalid indirect descriptor table of 16 bytes",
        ),
    ];
    for (descriptors, expected) in cases {
        let (mut driver, mut queue) = queue(false);
        for (index, (length, flags, next)) in (0..).zip(descriptors) {
            let descriptor = Descriptor {
                address: 0x1000,
                length: *length,
                flags: *flags,
                next: *next,
            };
            driver.write_descriptor(index, &descriptor).unwrap();
        }
        driver.make_available(0).unwrap();
        assert_eq!(queue.pop().unwrap_err().to_string(), expected);
    }
}

#[test]
fn an_invalid_available_index_is_refused() {
    let (mut driver, mut queue) = queue(false);
    driver.set_available_index(9).unwrap();
    let refused = queue.pop().unwrap_err();
    assert!(matches!(
        refused,
        QueueError::InvalidAvailableIndex { from: 0, to: 9 }
    ));
    // Without this limit, a guest could keep a device busy without a published chain.
    driver.set_available_index(8).unwrap();
    for _ in 0..8 {
        use_one(&mut queue);
    }
    driver.set_available_index(9).unwrap();
    assert!(queue.pop().is_err());
    let _ = queue.publish().unwrap();
    assert!(queue.pop().unwrap().is_some());
    driver.set_available_index(8).unwrap();
    assert!(queue.resume_notifications().is_err());
}

#[test]
fn queues_must_be_aligned_and_in_ram() {
    let memory = memory();
    let good = Driver::new(&memory, GuestAddress::new(0x1000), 8).queue_state(false);
    let refused = |change: fn(&mut QueueLayout)| {
        let mut state = good;
        change(&mut state.layout);
        Queue::new(memory.clone(), &state).unwrap_err()
    };
    for size in [0, 3, u16::MAX] {
        let mut state = good;
        state.layout.size = size;
        let error = Queue::new(memory.clone(), &state).unwrap_err();
        assert!(matches!(error, QueueError::InvalidSize { .. }));
    }
    let misaligned = [
        refused(|layout| layout.descriptors = GuestAddress::new(0x1008)),
        refused(|layout| layout.available = GuestAddress::new(0x1001)),
        refused(|layout| layout.used = GuestAddress::new(0x1002)),
    ];
    let outside = [
        refused(|layout| layout.descriptors = GuestAddress::new(0xfff0)),
        refused(|layout| layout.available = GuestAddress::new(0xfff0)),
        refused(|layout| layout.used = GuestAddress::new(u64::MAX - 3)),
        refused(|layout| layout.size = QueueLayout::MAX_SIZE),
    ];
    for error in misaligned {
        assert!(matches!(error, QueueError::Misaligned { .. }), "{error}");
    }
    for error in outside {
        assert!(matches!(error, QueueError::Memory(_)), "{error}");
    }
}

/// Both sides sleep when they have no work, and only the other side wakes them. A lost notification
/// would leave both asleep.
///
/// The test covers the notification protocol, not the memory barriers: it passes without them,
/// because the race window is too short to hit. The models in `tests/notification_model` cover the
/// barriers.
#[test]
fn no_notification_is_lost_between_driver_and_device() {
    const COUNT: usize = 200_000;
    let (mut driver, mut queue) = queue(true);
    let (notify, notifications) = channel();
    let (interrupt, interrupts) = channel();
    let deadline = Duration::from_secs(10);
    let device = thread::spawn(move || {
        let mut count = 0;
        while count < COUNT {
            while let Some(chain) = queue.pop().unwrap() {
                queue.complete(chain, 0).unwrap();
                count += 1;
            }
            if queue.publish().unwrap() {
                interrupt.send(()).unwrap();
            }
            if count < COUNT && !queue.resume_notifications().unwrap() {
                notifications.recv_timeout(deadline).unwrap();
            }
        }
    });
    let (mut added, mut used) = (0, 0);
    while used < COUNT {
        while added < COUNT && added - used < 8 {
            driver.add(&[buffer(0x4000, 1)], &[]).unwrap();
            added += 1;
            if driver.must_notify().unwrap() {
                // The device thread ends once it has used all chains.
                let _ = notify.send(());
            }
        }
        if !driver.ask_for_interrupt().unwrap() {
            interrupts.recv_timeout(deadline).unwrap();
        }
        used += driver.take_used().unwrap().len();
    }
    device.join().unwrap();
}

proptest! {
    /// Sessions of random length complete random chains. The driver receives each chain once.
    #[test]
    fn no_chain_is_lost_or_repeated_between_sessions(
        sessions in prop::collection::vec((0_usize..=8, 0_usize..=8, any::<u8>()), 1..60),
        uses_event_index: bool,
    ) {
        let (mut driver, mut queue) = queue(uses_event_index);
        let descriptor = Descriptor { address: 0x4000, length: 1, ..Descriptor::default() };
        let mut waiting = BTreeSet::new();
        for (added, taken, completed) in sessions {
            // Chains end in any order, so the driver looks for descriptors that are not in use.
            let free: Vec<_> = (0..8).filter(|head| !waiting.contains(head)).collect();
            for head in free.into_iter().take(added) {
                driver.write_descriptor(u16::try_from(head)?, &descriptor)?;
                driver.make_available(u16::try_from(head)?)?;
                waiting.insert(head);
            }
            let mut open = Vec::new();
            for number in 0..taken {
                let Some(chain) = queue.pop().unwrap() else { break };
                if completed & (1 << number) == 0 {
                    open.push(chain);
                } else {
                    queue.complete(chain, 0).unwrap();
                }
            }
            let _ = queue.publish().unwrap();
            for (head, _) in driver.take_used().unwrap() {
                prop_assert!(waiting.remove(&head));
            }
            queue.put_back_all(open).unwrap();
            let state = queue.state().unwrap();
            queue = Queue::new(queue.memory().clone(), &state).unwrap();
        }
        while let Some(chain) = queue.pop().unwrap() {
            prop_assert!(waiting.remove(&u32::from(chain.head)));
        }
        prop_assert!(waiting.is_empty());
    }

    /// Writes random values to the memory of the queue. The device must finish after a bounded
    /// number of chains, all of them valid.
    #[test]
    fn random_queue_contents_yield_only_valid_chains(
        writes in prop::collection::vec(
            (0_u64..0x120, prop_oneof![any::<u16>(), 0_u16..10]), 0..120),
        available in 0_u16..12,
        uses_event_index: bool,
    ) {
        let (mut driver, mut queue) = queue(uses_event_index);
        for (position, value) in writes {
            let address = GuestAddress::new(0x1000 + position * 2);
            queue.memory().write(address, &value)?;
        }
        driver.set_available_index(available)?;
        let mut count = 0;
        while let Ok(Some(chain)) = queue.pop() {
            count += 1;
            prop_assert!(count <= 8 && chain.buffers.len() <= 8);
            prop_assert!(chain.buffers.iter().all(|buffer| buffer.size > ByteSize::ZERO));
            let size = chain.readable().size().checked_add(chain.writable().size());
            prop_assert!(size.unwrap().as_u64() <= u32::MAX.into());
            queue.complete(chain, 0)?;
        }
        queue.publish()?;
        prop_assert!(queue.state().is_some());
    }
}
