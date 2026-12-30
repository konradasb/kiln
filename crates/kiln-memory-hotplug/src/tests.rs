//! Tests of the device with a simulated driver.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use kiln_memory::{Backing, RamRange, pluggable_range, x86_64_layout};
use kiln_units::GuestAddress;
use kiln_virtio::DeviceUnderTest;

use super::*;
use crate::request::Request;

const DATA: u64 = DeviceUnderTest::<MemoryHotplug>::DATA;

/// The address for responses.
const ANSWER: u64 = DATA + 0x100;

/// The block size.
const BLOCK: u64 = 2 << 20;

/// The address of the first block in a guest with less than 4 GiB of boot memory.
const START: u64 = 6 << 30;

const PLUG: u16 = 0;
const UNPLUG: u16 = 1;
const UNPLUG_ALL: u16 = 2;
const STATE: u16 = 3;

const DONE: [u16; 2] = [0, 0];
const REFUSED: [u16; 2] = [1, 0];
const BUSY: [u16; 2] = [2, 0];
const INVALID: [u16; 2] = [3, 0];

/// A simulated hypervisor that supports at most `limit` blocks, cannot remove the `stuck` one, and
/// fails halfway for the `torn` one.
#[derive(Debug, Default)]
struct Slots {
    limit: usize,
    stuck: Mutex<Option<GuestAddress>>,
    torn: Mutex<Option<GuestAddress>>,
    used: Mutex<Vec<GuestAddress>>,
}

impl Slots {
    /// Fails if a change of the block cannot be completed or undone.
    fn check(&self, range: RamRange) -> Result<(), HypervisorError> {
        if *self.torn.lock().unwrap() != Some(range.start) {
            return Ok(());
        }
        let refused = || Box::new(HypervisorError::TooManyMemoryRanges);
        Err(HypervisorError::MemoryNotRestored {
            source: refused(),
            refusal: refused(),
        })
    }
}

impl PluggableMemoryController for Slots {
    fn plug_memory(&self, memory: &GuestMemory, range: RamRange) -> Result<(), HypervisorError> {
        self.check(range)?;
        memory.host_range(range.start, range.size)?;
        let mut used = self.used.lock().unwrap();
        assert!(!used.contains(&range.start));
        if used.len() == self.limit {
            return Err(HypervisorError::TooManyMemoryRanges);
        }
        used.push(range.start);
        Ok(())
    }

    fn unplug_memory(&self, range: RamRange) -> Result<(), HypervisorError> {
        self.check(range)?;
        if *self.stuck.lock().unwrap() == Some(range.start) {
            return Err(HypervisorError::Refused {
                action: "remove memory",
                source: std::io::ErrorKind::OutOfMemory.into(),
            });
        }
        let mut used = self.used.lock().unwrap();
        let position = used.iter().position(|start| *start == range.start);
        used.swap_remove(position.unwrap());
        Ok(())
    }
}

/// The notifications of the observer.
#[derive(Clone, Debug, Default)]
struct Notifications {
    /// The number of blocks at each fulfilled request.
    fulfilled: Arc<Mutex<Vec<u64>>>,
    /// The number of changes that the host could not undo.
    torn_count: Arc<AtomicUsize>,
}

impl RequestObserver for Notifications {
    fn request_fulfilled(&self, plugged: ByteSize) {
        self.fulfilled
            .lock()
            .unwrap()
            .push(plugged.as_u64() / BLOCK);
    }

    fn memory_not_restored(&self, _error: HypervisorError) {
        self.torn_count.fetch_add(1, Ordering::Relaxed);
    }
}

/// A simulated guest, on a hypervisor that supports six blocks.
struct Guest {
    device: DeviceUnderTest<MemoryHotplug>,
    memory: GuestMemory,
    slots: Arc<Slots>,
    notifications: Notifications,
}

impl Guest {
    fn new(requested_blocks: u64) -> Self {
        let boot = x86_64_layout(ByteSize::from_mib(2));
        let size = ByteSize::from_mib(64);
        let more = pluggable_range(&boot, size, ByteSize::from_bytes(BLOCK));
        Self::with_memory(
            GuestMemory::with_pluggable(&boot, more, Backing::Private).unwrap(),
            requested_blocks,
        )
    }

    fn with_memory(memory: GuestMemory, requested_blocks: u64) -> Self {
        let slots = Arc::new(Slots {
            limit: 6,
            used: Mutex::new(memory.plugged_blocks().map(|block| block.start).collect()),
            ..Slots::default()
        });
        let notifications = Notifications::default();
        let device = MemoryHotplug::new(
            Arc::new(Worker::start("test").unwrap()),
            memory.clone(),
            slots.clone(),
            ByteSize::from_bytes(requested_blocks * BLOCK),
            Box::new(notifications.clone()),
        );
        let device = DeviceUnderTest::start(device.unwrap(), FEATURE_UNPLUGGED_INACCESSIBLE);
        Self {
            device,
            memory,
            slots,
            notifications,
        }
    }

    /// Sends a request for `count` blocks at an address. Returns the type of the response and its
    /// state.
    fn ask_at(&mut self, kind: u16, address: u64, count: u16) -> [u16; 2] {
        let mut request = [0; 24];
        request[..2].copy_from_slice(&kind.to_le_bytes());
        request[8..16].copy_from_slice(&address.to_le_bytes());
        request[16..18].copy_from_slice(&count.to_le_bytes());
        self.device.write(DATA, &request);
        self.device.ask(0, &[(DATA, 24)], &[(ANSWER, 10)]);
        assert_eq!(self.device.answers(0, 1)[0].1, 10);
        let answer = self.device.read(ANSWER, 10);
        [0, 8].map(|offset| u16::from_le_bytes([answer[offset], answer[offset + 1]]))
    }

    /// Sends a request for `count` blocks, starting with the block `first`.
    fn ask(&mut self, kind: u16, first: u64, count: u16) -> [u16; 2] {
        self.ask_at(kind, START + first * BLOCK, count)
    }

    /// Returns the plugged blocks, after a check that all components agree on them.
    fn blocks(&self) -> Vec<u64> {
        let blocks: Vec<_> = self.memory.plugged_blocks().collect();
        let mut used = self.slots.used.lock().unwrap().clone();
        used.sort_unstable();
        assert!(blocks.iter().map(|block| block.start).eq(used));
        let count = u64::try_from(blocks.len()).unwrap();
        let size = ByteSize::from_bytes(count * BLOCK);
        assert_eq!(self.device.device.plugged(), size);
        assert_eq!(registers(&self.device.device)[5], size.as_u64());
        let index = |block: &RamRange| (block.start.as_u64() - START) / BLOCK;
        blocks.iter().map(index).collect()
    }
}

/// Returns the configuration space as integers. The second one consists of the node and padding.
fn registers(device: &MemoryHotplug) -> [u64; 7] {
    let mut bytes = [0; 56];
    device.read_configuration(0, &mut bytes);
    let (numbers, _) = bytes.as_chunks();
    std::array::from_fn(|index| u64::from_le_bytes(numbers[index]))
}

#[test]
fn a_guest_gets_blocks_and_gives_them_back() {
    let mut guest = Guest::new(4);
    let size = 2 << 30;
    let expected = [BLOCK, 0, START, size, size, 0, 4 * BLOCK];
    assert_eq!(registers(&guest.device.device), expected);

    assert_eq!(guest.ask(PLUG, 1, 3), DONE);
    assert_eq!(guest.blocks(), [1, 2, 3]);
    let block = GuestAddress::new(START + 2 * BLOCK);
    guest.memory.write(block, &7_u64).unwrap();
    assert_eq!(guest.ask(UNPLUG, 2, 1), DONE);
    assert_eq!(guest.blocks(), [1, 3]);

    assert_eq!(guest.ask(STATE, 1, 1), [0, 0]);
    assert_eq!(guest.ask(STATE, 2, 1), [0, 1]);
    assert_eq!(guest.ask(STATE, 1, 3), [0, 2]);

    assert_eq!(guest.ask(PLUG, 2, 1), DONE);
    // The host has discarded the previous content. macOS does so when it needs the memory.
    if cfg!(target_os = "linux") {
        assert_eq!(guest.memory.read::<u64>(block).unwrap(), 0);
    }
    assert_eq!(guest.ask(UNPLUG_ALL, 0, 0), DONE);
    assert_eq!(guest.blocks(), [0; 0]);
}

#[test]
fn a_guest_gets_no_more_than_it_should_have() {
    let mut guest = Guest::new(2);
    assert_eq!(guest.ask(PLUG, 0, 3), REFUSED);
    assert_eq!(guest.ask(PLUG, 0, 2), DONE);
    assert_eq!(guest.ask(PLUG, 2, 1), REFUSED);
    guest.device.device.request(ByteSize::from_bytes(BLOCK));
    assert_eq!(registers(&guest.device.device)[6], BLOCK);
    // The device cannot force the guest to unplug blocks.
    assert_eq!(guest.blocks(), [0, 1]);
    assert_eq!(guest.ask(UNPLUG, 0, 1), DONE);
    assert_eq!(guest.ask(PLUG, 0, 1), REFUSED);
}

#[test]
fn it_is_said_once_that_a_guest_has_what_it_should_have() {
    let mut guest = Guest::new(2);
    let has_heard = |guest: &Guest, expected: &[u64]| {
        assert_eq!(*guest.notifications.fulfilled.lock().unwrap(), expected);
    };
    guest.ask(PLUG, 0, 1);
    has_heard(&guest, &[]);
    for _ in 0..3 {
        guest.ask(PLUG, 1, 1);
        guest.ask(UNPLUG, 1, 1);
    }
    has_heard(&guest, &[2]);
    // The guest already has the requested size.
    guest.device.device.request(ByteSize::from_bytes(BLOCK));
    has_heard(&guest, &[2, 1]);
    guest.device.device.request(ByteSize::from_bytes(3 * BLOCK));
    guest.ask(PLUG, 1, 2);
    has_heard(&guest, &[2, 1, 3]);
    // The requested size also applies after a reboot.
    guest.device.device.take_all().unwrap();
    guest.ask(PLUG, 0, 3);
    has_heard(&guest, &[2, 1, 3, 3]);

    // A reboot fulfils a request to unplug all blocks, but is not another request.
    guest.device.device.request(ByteSize::ZERO);
    has_heard(&guest, &[2, 1, 3, 3]);
    for _ in 0..2 {
        guest.device.device.take_all().unwrap();
        has_heard(&guest, &[2, 1, 3, 3, 0]);
    }
    guest.device.device.request(ByteSize::from_bytes(3 * BLOCK));
    guest.ask(PLUG, 0, 3);

    // A restored guest has the same blocks as before, so no request is pending.
    let guest = Guest::with_memory(guest.memory.clone(), 3);
    has_heard(&guest, &[]);
}

#[test]
fn requests_for_other_blocks_change_nothing() {
    let mut guest = Guest::new(6);
    guest.ask(PLUG, 1, 2);
    let last = START + (2 << 30) - BLOCK;
    for (kind, address, count) in [
        // Some of the blocks have the wrong state.
        (PLUG, START, 2),
        (UNPLUG, START, 2),
        // Invalid alignment or count.
        (PLUG, START + 0x1000, 1),
        (PLUG, START, 0),
        (UNPLUG, START + BLOCK, 0),
        (STATE, START, 0),
        // Outside the pluggable range.
        (PLUG, last, 2),
        (PLUG, 0, 1),
        (UNPLUG, 0, 1),
        (PLUG, u64::MAX - BLOCK + 1, u16::MAX),
        (STATE, last + BLOCK, 1),
        // Unknown request type.
        (4, START, 1),
    ] {
        let answer = guest.ask_at(kind, address, count);
        assert_eq!(answer, INVALID, "{kind} {address:#x} {count}");
    }
    assert_eq!(guest.blocks(), [1, 2]);
}

#[test]
fn a_request_that_the_host_cannot_fulfil_leaves_nothing() {
    let mut guest = Guest::new(16);
    assert_eq!(guest.ask(PLUG, 0, 4), DONE);
    assert_eq!(guest.ask(PLUG, 8, 4), BUSY);
    assert_eq!(guest.blocks(), [0, 1, 2, 3]);
    assert_eq!(guest.ask(PLUG, 8, 2), DONE);
}

#[test]
fn a_failed_request_to_unplug_leaves_all_blocks() {
    let mut guest = Guest::new(4);
    guest.ask(PLUG, 0, 4);
    let stuck = GuestAddress::new(START + 2 * BLOCK);
    *guest.slots.stuck.lock().unwrap() = Some(stuck);
    // The driver continues to use all blocks after this answer.
    assert_eq!(guest.ask(UNPLUG, 0, 4), BUSY);
    assert_eq!(guest.blocks(), [0, 1, 2, 3]);
    assert!(guest.device.device.take_all().is_err());
    // A driver that unplugs all blocks repeats the request.
    assert_eq!(guest.ask(UNPLUG_ALL, 0, 0), BUSY);
    assert_eq!(guest.blocks(), [2, 3]);
    *guest.slots.stuck.lock().unwrap() = None;
    assert_eq!(guest.ask(UNPLUG_ALL, 0, 0), DONE);
    assert_eq!(guest.blocks(), [0; 0]);
}

#[test]
fn a_driver_stops_after_a_request_to_plug_that_cannot_be_undone() {
    let mut guest = Guest::new(16);
    assert_eq!(guest.ask(PLUG, 0, 4), DONE);
    *guest.slots.stuck.lock().unwrap() = Some(GuestAddress::new(START + 9 * BLOCK));
    // The host supports only the first two of these blocks, and keeps the second one.
    assert_eq!(guest.ask(PLUG, 8, 4), INVALID);
    assert_eq!(guest.blocks(), [0, 1, 2, 3, 9]);
    assert_eq!(guest.notifications.torn_count.load(Ordering::Relaxed), 0);
}

#[test]
fn the_owner_learns_of_memory_in_an_unknown_state() {
    let mut guest = Guest::new(4);
    assert_eq!(guest.ask(PLUG, 0, 2), DONE);
    for (kind, first) in [(PLUG, 2), (UNPLUG, 1)] {
        let before = guest.notifications.torn_count.load(Ordering::Relaxed);
        *guest.slots.torn.lock().unwrap() = Some(GuestAddress::new(START + first * BLOCK));
        assert_eq!(guest.ask(kind, first, 1), INVALID);
        let after = guest.notifications.torn_count.load(Ordering::Relaxed);
        assert_eq!(after, before + 1);
    }
}

#[test]
fn a_driver_without_room_for_the_answer_gets_nothing() {
    let guest = &mut Guest::new(4);
    let mut request = [0; 24];
    request[8..16].copy_from_slice(&START.to_le_bytes());
    request[16] = 1;
    guest.device.write(DATA, &request);
    guest.device.ask(0, &[(DATA, 24)], &[(ANSWER, 9)]);
    guest.device.wait_until_broken();
    assert_eq!(guest.blocks(), [0; 0]);
}

#[test]
fn blocks_outlive_the_device_with_the_memory() {
    let mut guest = Guest::new(4);
    guest.ask(PLUG, 1, 2);
    let mut saved = [0; 56];
    guest.device.device.read_configuration(0, &mut saved);
    drop(guest.device.stop());

    let guest = Guest::with_memory(guest.memory.clone(), 3);
    assert_eq!(guest.blocks(), [1, 2]);
    let registers = &guest.device.device.registers;
    registers.restore(&saved);
    assert!(registers.announce_request());
    assert!(!registers.announce_request());
    guest.device.device.take_all().unwrap();
    assert_eq!(guest.blocks(), [0; 0]);
}

#[test]
fn held_blocks_do_not_change() {
    let mut guest = Guest::new(4);
    assert_eq!(guest.ask(PLUG, 0, 3), DONE);
    let hold = |guest: &Guest| guest.device.device.hold_blocks();
    let changes = guest.device.configuration_generation();
    for one in [hold(&guest), hold(&guest)] {
        assert_eq!(guest.ask(PLUG, 3, 1), BUSY);
        assert_eq!(guest.ask(UNPLUG, 0, 1), BUSY);
        assert_eq!(guest.ask(UNPLUG_ALL, 0, 0), BUSY);
        assert_eq!(guest.ask(STATE, 0, 3), [0, 0]);
        assert_eq!(guest.blocks(), [0, 1, 2]);
        assert_eq!(guest.device.configuration_generation(), changes);
        drop(one);
    }
    // The driver learns that it can repeat its request.
    assert_ne!(guest.device.configuration_generation(), changes);
    assert_eq!(guest.ask(PLUG, 3, 1), DONE);
    guest.device.device.take_all().unwrap();
    assert_eq!(guest.blocks(), [0; 0]);

    // Without a refused request, the driver has nothing to repeat.
    let changes = guest.device.configuration_generation();
    drop(hold(&guest));
    assert_eq!(guest.device.configuration_generation(), changes);
}

#[test]
fn the_end_of_a_hold_can_be_announced_in_advance() {
    let mut guest = Guest::new(4);
    let held = guest.device.device.hold_blocks();
    assert_eq!(guest.ask(PLUG, 0, 1), BUSY);
    let changes = guest.device.configuration_generation();
    held.announce_end();
    let announced = guest.device.configuration_generation();
    assert_ne!(announced, changes);
    held.announce_end();
    drop(held);
    assert_eq!(guest.device.configuration_generation(), announced);
}

#[test]
fn memory_that_cannot_grow_needs_no_device() {
    let memory = x86_64_layout(ByteSize::from_mib(2));
    let memory = GuestMemory::new(&memory, Backing::Private).unwrap();
    let slots = Arc::new(Slots::default());
    let worker = Arc::new(Worker::start("test").unwrap());
    let observer = Box::new(Notifications::default());
    assert!(MemoryHotplug::new(worker, memory, slots, ByteSize::ZERO, observer).is_none());
}

#[test]
fn a_request_that_comes_while_the_driver_asks_is_not_mixed_up_with_the_last_one() {
    const REQUESTS: usize = 20_000;
    let guest = Guest::new(0);
    let blocks = &guest.device.device.blocks;
    thread::scope(|scope| {
        let host = scope.spawn(|| {
            for _ in 0..REQUESTS {
                blocks.set_requested(ByteSize::from_bytes(BLOCK));
                blocks.set_requested(ByteSize::ZERO);
            }
        });
        while !host.is_finished() {
            blocks.answer(Request::Unknown);
        }
    });
    // The guest never plugged the block, so only the requests for zero bytes were fulfilled.
    assert_eq!(
        *guest.notifications.fulfilled.lock().unwrap(),
        vec![0; REQUESTS]
    );
}
