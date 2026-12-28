//! The memory device, whose driver plugs and unplugs blocks of memory.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use arbitrary::{Arbitrary, Unstructured};
use kiln_event_loop::Worker;
use kiln_hypervisor::{HypervisorError, PluggableMemoryController};
use kiln_memory::{Backing, GuestMemory, RamRange, pluggable_range, x86_64_layout};
use kiln_memory_hotplug::{MemoryHotplug, RequestObserver};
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

/// The host side, which requests memory sizes.
struct Host {
    /// The guest memory.
    memory: GuestMemory,
    /// The simulated hypervisor.
    slots: Arc<Slots>,
    /// The requested size.
    requests: Requests,
}

impl Host {
    /// Checks that the device, the hypervisor and the guest memory agree on the plugged blocks.
    fn check(&self, plugged: ByteSize) {
        let mut used = self.slots.0.lock().unwrap().clone();
        used.sort_unstable();
        assert!(
            self.memory
                .plugged_blocks()
                .map(|block| block.start)
                .eq(used)
        );
        let count = self.memory.plugged_blocks().count();
        assert_eq!(plugged.as_u64(), u64::try_from(count).unwrap() * BLOCK);
    }
}

impl HostSide<MemoryHotplug> for Host {
    fn act(&mut self, device: &MemoryHotplug, action: u8, _content: &[u8]) {
        let blocks = u64::from(action) % (MOST_BLOCKS + 1);
        self.requests.0.fetch_add(1, Ordering::Relaxed);
        device.request(ByteSize::from_bytes(blocks * BLOCK));
        self.check(device.plugged());
    }

    fn take(&mut self) {}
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
    };
    let device = device.unwrap();
    device_session::run(device, &worker, &mut host, block_request, &mut input);
}
