//! The configuration space of the device.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use kiln_virtio::read_registers;
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout};

use crate::blocks::Blocks;

/// The layout of the configuration space (`struct virtio_mem_config`).
#[derive(Clone, Copy, Debug, FromBytes, Immutable, IntoBytes, KnownLayout)]
#[repr(C)]
struct Layout {
    /// The block size.
    block_size: u64,
    /// The NUMA node, which is not valid because the corresponding feature is not offered.
    node: u16,
    /// Padding.
    padding: [u16; 3],
    /// The address of the first block.
    start: u64,
    /// The size of the whole range.
    size: u64,
    /// The size of the usable part, which is the whole range.
    usable: u64,
    /// The size of the plugged blocks.
    plugged: u64,
    /// The requested size.
    requested: u64,
}

/// The configuration space, with its values from the state of the blocks.
#[derive(Debug)]
pub(crate) struct Registers {
    /// The state of the blocks.
    blocks: Arc<Blocks>,
    /// The last requested size that the driver was notified of, in bytes.
    announced: AtomicU64,
}

impl Registers {
    /// Creates the configuration space for these blocks.
    pub(crate) fn new(blocks: Arc<Blocks>) -> Self {
        let announced = AtomicU64::new(blocks.requested().as_u64());
        Self { blocks, announced }
    }

    /// Records that the driver is notified of the requested size. Returns whether the size has
    /// changed since the last notification.
    pub(crate) fn announce_request(&self) -> bool {
        let requested = self.blocks.requested().as_u64();
        self.announced.swap(requested, Ordering::Relaxed) != requested
    }

    /// Handles a read by the driver.
    pub(crate) fn read(&self, offset: u64, data: &mut [u8]) {
        let pluggable = self.blocks.pluggable();
        let size = pluggable.range.size.as_u64().to_le();
        let registers = Layout {
            block_size: pluggable.block_size.as_u64().to_le(),
            node: 0,
            padding: [0; 3],
            start: pluggable.range.start.as_u64().to_le(),
            size,
            usable: size,
            plugged: self.blocks.plugged().as_u64().to_le(),
            requested: self.blocks.requested().as_u64().to_le(),
        };
        read_registers(registers.as_bytes(), offset, data);
    }

    /// Restores the last announced size from a saved configuration space. The requested size may be
    /// different after the restore.
    pub(crate) fn restore(&self, saved: &[u8]) {
        if let Ok((saved, _)) = Layout::read_from_prefix(saved) {
            let requested = u64::from_le(saved.requested);
            self.announced.store(requested, Ordering::Relaxed);
        }
    }
}
