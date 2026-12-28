//! virtio-blk device for disk images and overlays.
//!
//! A task takes requests from the queue, validates them and submits them to the host's kernel
//! through `io_uring`, so no thread waits for the storage. If the host forbids `io_uring`, the task
//! executes them itself. Data is transferred directly between the file and guest memory.
//!
//! With an overlay, the guest can write to a disk whose base does not change. The overlay is a
//! separate file that contains the written sectors. `kiln-overlay` implements the format.
//!
//! The base can also be a qcow2, VHD, VHDX or VMDK image, which `kiln-image-formats` parses.
#![deny(unsafe_code)]
#![cfg(target_os = "linux")]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod activity;
mod block_order;
mod converting;
mod copy_guard;
mod copying;
mod disk;
mod disk_error;
#[expect(
    unsafe_code,
    reason = "no safe library creates a ring in another process"
)]
mod disk_ring;
mod disk_source;
mod disk_transfer;
mod disk_writer;
mod fetching;
mod formatted_image;
mod formatted_reads;
mod io_method;
#[expect(unsafe_code, reason = "shares memory with the kernel")]
mod kernel_queues;
mod layer_files;
mod memory_files;
mod merging;
mod overlaid;
mod overlay_file;
mod received_overlay;
mod request;
#[expect(unsafe_code, reason = "passes addresses in guest memory to the kernel")]
mod ring;
#[expect(unsafe_code, reason = "forks the process")]
mod ring_server;
#[expect(unsafe_code, reason = "calls the kernel for a ring of another process")]
mod ring_supply;
mod saving;
mod settling;
mod slow_writes;
mod spare_queues;
mod storage;
#[expect(unsafe_code, reason = "passes addresses in guest memory to the kernel")]
mod system_calls;
mod task;

use std::fs::File;
use std::mem::offset_of;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use activity::DiskCounters;
use block_order::QueueClaims;
use kiln_event_loop::Worker;
use kiln_image::ImageAccess;
use kiln_rate_limit::RateLimits;
use kiln_units::ByteSize;
use kiln_virtio::{Device, DeviceKind, DriverSignal, Session, SessionRunner, read_registers};
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};
use zerocopy::{Immutable, IntoBytes};

pub use activity::DiskActivity;
pub use converting::convert_image;
pub use copy_guard::CopyGuard;
pub use disk::Disk;
pub use disk_error::DiskError;
pub use disk_transfer::{DiskPass, DiskTransfer};
pub use disk_writer::DiskWriter;
use fetching::Fetching;
use formatted_reads::FormattedReads;
pub use io_method::IoMethod;
pub use kiln_image::PageCache;
pub use kiln_image_formats::{
    ConversionError, FormatError, ImageFormat, ImageOutline, Unsupported,
};
pub use kiln_overlay::{
    ChangesSince, OverlayError, OverlayOutline, SavedPart, SnapshotBasis, WhenNew,
};
pub use kiln_served_image::{OnTimeout, ServerError, ServerFiles, ServerSettings};
pub use layer_files::LayerFile;
pub use merging::{UnlistedLayers, merge_layers, write_merged_layers};
use overlaid::Overlaid;
use overlay_file::Lifetime;
pub use overlay_file::{NewOverlay, OverlayLocation, PassedOverlay};
pub use received_overlay::ReceivedOverlayFile;
use request::MAX_CLEARED_SECTORS;
pub use ring_server::socket_connection::SocketTypes;
pub use ring_supply::RingSupply;
pub use saving::{CopyError, DiskCopy, write_copies};
pub use settling::Settler;
use settling::settling;
use storage::Storage;
use task::{BlockTask, QueueResources};

/// The number of descriptors in a queue. With indirect tables, each request uses one, so Linux can
/// have this number of requests in flight.
const QUEUE_SIZE: u16 = 256;

/// The maximum number of data buffers in a request: the maximum of a chain without the header and
/// the status.
const MAX_SEGMENTS: u32 = 254;

/// `VIRTIO_BLK_F_SEG_MAX`: the configuration contains the maximum number of data buffers.
const FEATURE_MAX_SEGMENTS: u64 = 1 << 2;

/// `VIRTIO_BLK_F_RO`: the disk is read-only.
const FEATURE_READ_ONLY: u64 = 1 << 5;

/// `VIRTIO_BLK_F_FLUSH`: the driver can request a flush. Without this feature, every write must be
/// durable at completion.
const FEATURE_FLUSH: u64 = 1 << 9;

/// `VIRTIO_BLK_F_DISCARD`: the driver can discard sectors.
const FEATURE_DISCARD: u64 = 1 << 13;

/// `VIRTIO_BLK_F_WRITE_ZEROES`: the driver can write zeros without a buffer.
const FEATURE_WRITE_ZEROES: u64 = 1 << 14;

/// The recommended alignment of discarded sectors: a block of 4 KiB. The file systems of the host
/// deallocate only whole blocks.
const DISCARD_ALIGNMENT: u32 = 8;

/// `VIRTIO_BLK_F_MQ`: the device has several queues.
const FEATURE_SEVERAL_QUEUES: u64 = 1 << 12;

/// A virtio-blk device.
#[derive(Debug)]
pub struct Block {
    /// Runs the task of each queue.
    runner: SessionRunner,
    /// The disk, replaced by a fork of the VM.
    storage: Mutex<Arc<Storage>>,
    /// The rate limits.
    limits: RateLimits,
    /// The size of each queue.
    queue_sizes: Vec<u16>,
    /// The I/O statistics of each queue.
    counters: Vec<Arc<DiskCounters>>,
    /// Wakes the task of each queue when another task has committed its writes. A single queue has
    /// no event. The events exist before a driver activates the device, because the confined vCPU
    /// thread that starts the tasks cannot create files.
    commit_wakeups: Vec<Arc<EventFd>>,
    /// Wakes the task of each queue when a read from a disk server can continue. Without a server,
    /// there is no event. The events exist early for the same reason.
    fetch_events: Vec<Arc<EventFd>>,
    /// The capacity that the driver has last been told of. It reads the capacity before it
    /// activates the device.
    announced_sectors: AtomicU64,
    /// Notifies the driver of a new capacity, if a driver is active.
    signal: Mutex<Option<Arc<DriverSignal>>>,
}

/// The effect of a fork on the layers of a disk.
#[derive(Debug)]
pub enum FreezeOutcome {
    /// The overlay is empty, so the disk keeps it, and other VMs can use the layers unchanged.
    Unchanged,
    /// The overlay is a layer now, and the disk has a new one.
    Frozen {
        /// Makes the layer durable. A temporary layer has none.
        settler: Option<Box<Settler>>,
    },
}

/// The configuration registers, up to the last one in use.
#[derive(Clone, Copy, Debug, Immutable, IntoBytes)]
#[repr(C)]
struct BlockConfiguration {
    /// The capacity in sectors.
    capacity: u64,
    /// The maximum size of a buffer. The feature is not offered.
    max_segment_size: u32,
    /// The maximum number of data buffers in a request.
    max_segments: u32,
    /// The geometry, the block size, the topology and the cache mode. Their features are not
    /// offered.
    not_offered: [u8; 18],
    /// The number of queues, or zero if the feature is not offered.
    queue_count: u16,
    /// The maximum number of sectors in a discard request.
    max_discard_sectors: u32,
    /// The maximum number of segments in a discard request.
    max_discard_segments: u32,
    /// The recommended alignment of discarded sectors.
    discard_alignment: u32,
    /// The maximum number of sectors in a write-zeroes request.
    max_zeroed_sectors: u32,
    /// The maximum number of segments in a write-zeroes request.
    max_zeroed_segments: u32,
    /// Whether a write-zeroes request can deallocate sectors.
    zeroing_may_deallocate: u8,
    /// Reserved.
    reserved: [u8; 7],
}

impl Block {
    /// Returns a device for `disk`, with one queue for each of `workers`. The same worker can serve
    /// several queues, unless `method` blocks its thread. Requests beyond `limits` stay in the
    /// queues, which share the limits.
    ///
    /// # Errors
    ///
    /// Fails if `method` is `io_uring` and `rings` cannot create a ring, or if this process has too
    /// many open files.
    pub fn new(
        workers: Vec<Arc<Worker>>,
        disk: Disk,
        method: IoMethod,
        rings: Arc<RingSupply>,
        limits: RateLimits,
    ) -> Result<Self, DiskError> {
        let queue_count = workers.len();
        let wakeup_count = if queue_count > 1 { queue_count } else { 0 };
        let has_server = disk.servers().next().is_some();
        let fetch_event_count = if has_server { queue_count } else { 0 };
        Ok(Self {
            runner: SessionRunner::with_workers(workers),
            announced_sectors: AtomicU64::new(disk.sector_count()),
            storage: Mutex::new(Arc::new(Storage::new(disk, method, rings, queue_count)?)),
            limits,
            queue_sizes: vec![QUEUE_SIZE; queue_count],
            counters: (0..queue_count).map(|_| Arc::default()).collect(),
            commit_wakeups: events(wakeup_count)?,
            fetch_events: events(fetch_event_count)?,
            signal: Mutex::new(None),
        })
    }

    /// Returns the I/O statistics.
    #[must_use]
    pub fn activity(&self) -> DiskActivity {
        let mut activity = DiskActivity {
            throttled: self.limits.throttled(),
            ..DiskActivity::default()
        };
        for counters in &self.counters {
            counters.add_to(&mut activity);
        }
        activity
    }

    /// Returns the rate limits.
    #[must_use]
    pub fn limits(&self) -> &RateLimits {
        &self.limits
    }

    /// Applies changed rate limits to waiting requests immediately.
    pub fn apply_limits(&self) {
        self.limits.end_pause();
        self.runner.wake();
    }

    /// Returns the size of the disk.
    #[must_use]
    pub fn size(&self) -> ByteSize {
        self.storage().disk.size()
    }

    /// Changes the size of the disk and notifies the driver. A disk with an overlay can only grow.
    /// Without an overlay, Kiln extends a file that is too small, if the guest can write to it. In
    /// all other cases, the file or block device must already have this size.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the disk cannot have this size.
    pub fn resize(&self, size: ByteSize) -> Result<(), DiskError> {
        self.storage().disk.resize(size)?;
        self.announce_size();
        Ok(())
    }

    /// Notifies the driver of a capacity that it may not know. Without an active driver, no
    /// notification is necessary, because the next driver reads the capacity at its start.
    fn announce_size(&self) {
        let signal = self.signal.lock().unwrap_or_else(PoisonError::into_inner);
        let sector_count = self.storage().disk.sector_count();
        if let Some(signal) = &*signal
            && self.announced_sectors.swap(sector_count, Ordering::Relaxed) != sector_count
        {
            signal.configuration_changed();
        }
    }

    /// Freezes the overlay into a layer that other VMs can share, unless the overlay is empty. The
    /// guest then writes to the overlay `new`. The device must be at rest. This method does not
    /// wait for the storage: the returned [`Settler`] does, possibly in another process.
    ///
    /// # Errors
    ///
    /// Fails without an effect if there is no overlay, if there are too many layers, or if a system
    /// call fails.
    pub fn freeze_overlay(&self, new: NewOverlay) -> Result<FreezeOutcome, DiskError> {
        let current = self.storage();
        let overlay = current.disk.overlay().ok_or(DiskError::NotShareable)?;
        let (sender, below) = match overlay.lifetime() {
            Lifetime::Kept => {
                let (sender, below) = settling().map_err(DiskError::Pipe)?;
                (Some(sender), Some(below))
            }
            Lifetime::Temporary => (None, None),
        };
        let Some(disk) = current.disk.on_top(new, below)? else {
            return Ok(FreezeOutcome::Unchanged);
        };
        // The freeze cannot be undone, so all other steps that can fail precede it.
        let next = Arc::new(current.successor(disk)?);
        let settler = sender
            .map(|sender| overlay.freeze(sender))
            .transpose()?
            .map(Box::new);
        *self.storage.lock().unwrap_or_else(PoisonError::into_inner) = next;
        Ok(FreezeOutcome::Frozen { settler })
    }

    /// Replaces the lowest `count` layers with one merged layer of the same content, so that the
    /// disk can have further layers. The device must be at rest.
    ///
    /// # Errors
    ///
    /// Fails without an effect if there is no overlay, if the disk has fewer layers, if the file
    /// does not contain exactly these layers, if a sync of the overlay takes several seconds, or if
    /// a system call fails.
    pub fn use_merged_layer(&self, count: usize, merged: File) -> Result<(), DiskError> {
        let current = self.storage();
        let (disk, layers) = current.disk.with_merged_layer(count, merged)?;
        let next = Arc::new(current.successor(disk)?);
        current.finish_earlier_sync()?;
        // This is the last step that can fail.
        current.disk.hand_overlay_to(&next.disk, layers)?;
        *self.storage.lock().unwrap_or_else(PoisonError::into_inner) = next;
        Ok(())
    }

    /// Returns the disk for a process that is about to be forked, with a new overlay if this disk
    /// has one. The current overlay must be frozen or empty.
    ///
    /// # Errors
    ///
    /// Fails if the guest writes to the base, or if this process has too many open files.
    pub fn share_disk(&self, overlay: Option<NewOverlay>) -> Result<Disk, DiskError> {
        self.storage().disk.share(overlay)
    }

    /// Returns the copy of the disk for a snapshot. The device must be at rest until the copy is
    /// written.
    ///
    /// # Errors
    ///
    /// Fails if the disk has no overlay or too many layers.
    pub fn disk_copy(&self, basis: SnapshotBasis) -> Result<DiskCopy, DiskError> {
        self.storage().disk.copy(basis)
    }

    /// Allows the guest to run during the copy of its disk: when the device continues, writes to
    /// uncopied sectors wait until these are copied. The device must have been at rest since the
    /// creation of the copy.
    pub fn guard_copy(&self, guard: CopyGuard) {
        if let Some(overlay) = self.storage().disk.overlay() {
            overlay.guard_copy(guard);
        }
    }

    /// Describes the overlay for its copy on another host. The device can run.
    ///
    /// # Errors
    ///
    /// Fails if the disk has no overlay, or if the device is currently being stopped or started.
    pub fn overlay_outline(&self) -> Result<OverlayOutline, DiskError> {
        self.storage().disk.overlay_outline()
    }

    /// Starts to copy the overlay to another host. The device can run, and logs all writes until
    /// the transfer is dropped. The disk must keep its size and its layers during that time.
    ///
    /// # Errors
    ///
    /// Fails if the disk has no overlay, if the device is currently being stopped or started, or if
    /// the storage has lost data of the guest.
    pub fn begin_transfer(&self) -> Result<DiskTransfer, DiskError> {
        self.storage().disk.begin_transfer()
    }

    /// Checks that the overlay contains all data that the guest has written, that is, that no sync
    /// has failed. The device must be at rest.
    ///
    /// # Errors
    ///
    /// Fails if the storage has lost data.
    pub fn check_syncs(&self) -> Result<(), DiskError> {
        match self.storage().disk.overlay() {
            Some(overlay) => overlay.check_syncs(),
            None => Ok(()),
        }
    }

    /// Continues the change tracking from `changes`, so that the next snapshot can be incremental,
    /// or stops it. Returns the changes until now. The device must be at rest.
    #[must_use = "the changes are needed if the snapshot fails"]
    pub fn replace_changes(&self, changes: Option<ChangesSince>) -> Option<ChangesSince> {
        self.storage().disk.replace_changes(changes)
    }

    /// Reverts [`Self::replace_changes`], which returned `until_then`. The changes since then are
    /// added. The device must be at rest.
    pub fn restore_changes(&self, until_then: Option<ChangesSince>) {
        let since = self.replace_changes(None);
        let changes = until_then.map(|mut changes| {
            if let Some(since) = since {
                changes.add(&since);
            }
            changes
        });
        let _ = self.replace_changes(changes);
    }

    /// Returns the number of queues for the driver, or zero if there is only one.
    fn announced_queue_count(&self) -> u16 {
        match u16::try_from(self.queue_sizes.len()) {
            Ok(count) if count > 1 => count,
            _ => 0,
        }
    }

    /// Returns the current disk and its rings.
    fn storage(&self) -> Arc<Storage> {
        Arc::clone(&self.storage.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Unlocks the files of the disk, so that another VM can use them. The device must be at rest,
    /// and must not be used before [`Self::lock_files_again`] has succeeded.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the operation.
    pub fn unlock_files(&self) -> std::io::Result<()> {
        self.storage().disk.unlock()
    }

    /// Locks the files again, without a wait.
    ///
    /// # Errors
    ///
    /// Fails if another VM uses one of the files, and at least one of the two writes to it.
    pub fn lock_files_again(&self) -> Result<(), DiskError> {
        self.storage().disk.lock_again()
    }

    /// Returns the writer that makes the content of the disk complete and durable on the host.
    #[must_use]
    pub fn disk_writer(&self) -> DiskWriter {
        self.storage().disk.writer()
    }
}

impl Device for Block {
    fn kind(&self) -> DeviceKind {
        DeviceKind::Block
    }

    fn features(&self) -> u64 {
        let access = match self.storage().disk.access() {
            ImageAccess::ReadOnly => FEATURE_READ_ONLY,
            ImageAccess::ReadWrite => FEATURE_DISCARD | FEATURE_WRITE_ZEROES,
        };
        let queues = match self.announced_queue_count() {
            0 => 0,
            _ => FEATURE_SEVERAL_QUEUES,
        };
        FEATURE_MAX_SEGMENTS | FEATURE_FLUSH | access | queues
    }

    fn queue_sizes(&self) -> &[u16] {
        &self.queue_sizes
    }

    fn read_configuration(&self, offset: u64, data: &mut [u8]) {
        let configuration = BlockConfiguration {
            capacity: self.storage().disk.sector_count(),
            max_segment_size: 0,
            max_segments: MAX_SEGMENTS,
            not_offered: [0; 18],
            queue_count: self.announced_queue_count(),
            max_discard_sectors: MAX_CLEARED_SECTORS,
            max_discard_segments: 1,
            discard_alignment: DISCARD_ALIGNMENT,
            max_zeroed_sectors: MAX_CLEARED_SECTORS,
            max_zeroed_segments: 1,
            zeroing_may_deallocate: 1,
            reserved: [0; 7],
        };
        read_registers(configuration.as_bytes(), offset, data);
    }

    fn readable_registers(&self, features: u64) -> usize {
        if features & (FEATURE_DISCARD | FEATURE_WRITE_ZEROES) == 0 {
            // A guest from an old snapshot can have a disk with only these registers.
            offset_of!(BlockConfiguration, max_discard_sectors)
        } else {
            size_of::<BlockConfiguration>()
        }
    }

    fn runner(&self) -> &SessionRunner {
        &self.runner
    }

    fn start(&self, session: Session) {
        *self.signal.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(Arc::clone(&session.signal));
        self.announce_size();
        let storage = self.storage();
        let count = session.queues.len();
        let overlaid = storage.disk.overlay().filter(|_| count > 0);
        let overlaid = overlaid.map(|file| Overlaid::for_queues(file, count, &self.commit_wakeups));
        let mut overlaid = match overlaid.transpose() {
            Ok(overlaid) => overlaid.unwrap_or_default().into_iter(),
            Err(error) => {
                log::error!("cannot start disk {}: {error}", storage.disk.id());
                session.signal.report_broken();
                return;
            }
        };
        let mut claims =
            QueueClaims::for_queues(&storage.disk, count, &self.commit_wakeups).into_iter();
        let mut fetching = self.fetch_events.iter();
        let mut counters = self.counters.iter();
        self.runner.start_each(session, |session, sources| {
            let resources = QueueResources {
                overlaid: overlaid.next(),
                claims: claims.next(),
                formatted: FormattedReads::new(&storage),
                fetching: fetching
                    .next()
                    .map(|event| Fetching::new(&storage.disk, Arc::clone(event))),
                counters: counters.next().map_or_default(Arc::clone),
            };
            let (storage, limits) = (Arc::clone(&storage), self.limits.clone());
            BlockTask::new(session, storage, resources, limits, sources)
        });
    }

    fn forget_driver(&self) {
        self.signal
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

/// Returns this number of events.
fn events(count: usize) -> Result<Vec<Arc<EventFd>>, DiskError> {
    let events = (0..count).map(|_| EventFd::new(EFD_NONBLOCK).map(Arc::new));
    events.collect::<Result<_, _>>().map_err(DiskError::Event)
}

#[cfg(test)]
mod tests;
