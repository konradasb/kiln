//! The memory device, whose driver plugs and unplugs blocks of memory.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use arbitrary::{Arbitrary, Unstructured};
use kiln_event_loop::Worker;
use kiln_hypervisor::{HypervisorError, PluggableMemoryController};
use kiln_memory::{Backing, GuestMemory, RamRange, pluggable_range, x86_64_layout};
use kiln_memory_hotplug::{HeldBlocks, MemoryHotplug, RequestObserver};
use kiln_units::{ByteSize, GuestAddress};

use crate::device_session::{self, HostSide, Request};

/// The size of a block.
const BLOCK: u64 = 2 << 20;

/// The address of the first block, for a guest with less than 4 GiB at boot.
const START: u64 = 6 << 30;

/// The number of blocks that the simulated hypervisor supports.
const ROOM: usize = 24;

/// The maximum number of requested blocks, which exceeds the limit of the hypervisor.
const MOST_BLOCKS: u64 = 32;

/// The first action that holds or releases the blocks. The lower ones request a size.
const HOLD: u8 = 224;

/// The simulated hypervisor, with the blocks that the guest can use.
#[derive(Debug, Default)]
struct Slots(Mutex<Vec<GuestAddress>>);

impl PluggableMemoryController for Slots {
    fn plug_memory(&self, memory: &GuestMemory, range: RamRange) -> Result<(), HypervisorError> {
        assert_eq!(range.size.as_u64(), BLOCK);
        memory.host_range(range.start, range.size)?;
        let mut used = self.0.lock().unwrap();
        assert!(!used.contains(&range.start), "the block is already plugged");
        if used.len() == ROOM {
            return Err(HypervisorError::TooManyMemoryRanges);
        }
        used.push(range.start);
        Ok(())
    }

    fn unplug_memory(&self, range: RamRange) -> Result<(), HypervisorError> {
        let mut used = self.0.lock().unwrap();
        let position = used.iter().position(|start| *start == range.start);
        used.swap_remove(position.unwrap());
        Ok(())
    }
}

/// The remaining number of permitted notifications that the guest has reached the requested size.
#[derive(Clone, Debug)]
struct Requests(Arc<AtomicU32>);

impl RequestObserver for Requests {
    fn request_fulfilled(&self, _plugged: ByteSize) {
        let left = self.0.fetch_sub(1, Ordering::Relaxed);
        assert!(left > 0, "more notifications than requests");
    }

    fn memory_not_restored(&self, error: HypervisorError) {
        unreachable!("the simulated hypervisor can undo each change: {error}");
    }
}

/// The host side, which requests memory sizes, and migrates the VM.
struct Host {
    /// The guest memory.
    memory: GuestMemory,
    /// The simulated hypervisor.
    slots: Arc<Slots>,
    /// The requested size.
    requests: Requests,
    /// The migrations, during which no block may change.
    migrations: Vec<HeldBlocks>,
    /// The blocks that were plugged at the start of the first migration.
    held: Vec<GuestAddress>,
}

impl Host {
    /// Returns the plugged blocks.
    fn plugged(&self) -> Vec<GuestAddress> {
        let blocks = self.memory.plugged_blocks();
        blocks.map(|block| block.start).collect()
    }

    /// Checks that the device, the hypervisor and the guest memory agree on the plugged blocks.
    fn check(&self, plugged: ByteSize) {
        let mut used = self.slots.0.lock().unwrap().clone();
        used.sort_unstable();
        assert_eq!(self.plugged(), used);
        let count = u64::try_from(used.len()).unwrap();
        assert_eq!(plugged.as_u64(), count * BLOCK);
    }
}

impl HostSide<MemoryHotplug> for Host {
    fn act(&mut self, device: &MemoryHotplug, action: u8, _content: &[u8]) {
        if action >= HOLD {
            if action.is_multiple_of(2) {
                let migration = device.hold_blocks();
                if self.migrations.is_empty() {
                    self.held = self.plugged();
                }
                self.migrations.push(migration);
            } else if let Some(migration) = self.migrations.pop() {
                migration.announce_end();
            }
            return;
        }
        let blocks = u64::from(action) % (MOST_BLOCKS + 1);
        self.requests.0.fetch_add(1, Ordering::Relaxed);
        device.request(ByteSize::from_bytes(blocks * BLOCK));
        self.check(device.plugged());
    }

    fn take(&mut self) {
        if !self.migrations.is_empty() {
            assert_eq!(self.plugged(), self.held, "a held block has changed");
        }
    }
}

/// Creates a request, mostly for valid blocks.
fn block_request(bytes: &mut Unstructured<'_>) -> arbitrary::Result<Request> {
    let (kind, first, count) = <(u8, u8, u8)>::arbitrary(bytes)?;
    let (offset, room) = <(u8, u8)>::arbitrary(bytes)?;
    // Some addresses are not aligned to a block.
    let offset = u64::from(offset.saturating_sub(250)) << 12;
    let address = START + u64::from(first % 48) * BLOCK + offset;
    let mut content = vec![0; 24];
    content[0] = kind % 5;
    content[8..16].copy_from_slice(&address.to_le_bytes());
    content[16] = count % 40;
    Ok(Request {
        content,
        room: u32::from(room % 16) + 6,
    })
}

/// Runs arbitrary driver actions on a memory device.
pub fn memory_hotplug(data: &[u8]) {
    let mut input = Unstructured::new(data);
    let boot = x86_64_layout(ByteSize::from_mib(2));
    let more = pluggable_range(&boot, ByteSize::from_mib(64), ByteSize::from_bytes(BLOCK));
    let memory = GuestMemory::with_pluggable(&boot, more, Backing::Private).unwrap();
    let slots = Arc::new(Slots::default());
    let worker = Arc::new(Worker::stepped().unwrap());
    let requested = ByteSize::from_bytes(MOST_BLOCKS / 2 * BLOCK);
    let requests = Requests(Arc::new(AtomicU32::new(1)));
    let device = MemoryHotplug::new(
        Arc::clone(&worker),
        memory.clone(),
        slots.clone(),
        requested,
        Box::new(requests.clone()),
    );
    let mut host = Host {
        memory,
        slots,
        requests,
        migrations: Vec::new(),
        held: Vec::new(),
    };
    let device = device.unwrap();
    device_session::run(device, &worker, &mut host, block_request, &mut input);
}
