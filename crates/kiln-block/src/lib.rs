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
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod activity;
mod block_order;
mod configuration;
mod converting;
mod copy_guard;
mod copying;
mod directory_sync;
mod disk;
mod disk_error;
mod disk_file;
mod disk_source;
mod disk_transfer;
mod disk_writer;
mod fetching;
mod formatted_image;
mod formatted_reads;
mod io_method;
mod layer_files;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod memory_files;
mod merging;
mod overlaid;
mod overlay_file;
mod received_overlay;
mod request;
#[expect(unsafe_code, reason = "passes addresses in guest memory to the kernel")]
mod ring;
mod saving;
mod settling;
mod slow_writes;
mod socket_types;
mod spare_queues;
mod storage;
mod system_calls;
mod task;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

use std::fs::File;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use activity::DiskCounters;
use block_order::QueueClaims;
use configuration::{
    BlockConfiguration, FEATURE_DISCARD, FEATURE_FLUSH, FEATURE_MAX_SEGMENTS, FEATURE_READ_ONLY,
    FEATURE_SEVERAL_QUEUES, FEATURE_WRITE_ZEROES,
};
use kiln_event::Event;
use kiln_event_loop::Worker;
use kiln_image::ImageAccess;
use kiln_rate_limit::RateLimits;
use kiln_units::ByteSize;
use kiln_virtio::{Device, DeviceKind, DriverSignal, Session, SessionRunner, read_registers};
use zerocopy::IntoBytes;

pub use activity::DiskActivity;
pub use converting::convert_image;
pub use copy_guard::CopyGuard;
pub use disk::Disk;
#[cfg(target_os = "macos")]
pub use disk::parts::{DiskDescription, DiskParts};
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
pub use saving::{CopyError, DiskCopy, write_copies};
pub use settling::Settler;
use settling::settling;
pub use socket_types::SocketTypes;
use storage::Storage;
pub use system::rings::RingSupply;
use task::{BlockTask, QueueResources};

/// The number of descriptors in a queue. With indirect tables, each request uses one, so Linux can
/// have this number of requests in flight.
const QUEUE_SIZE: u16 = 256;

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
    commit_wakeups: Vec<Arc<Event>>,
    /// Wakes the task of each queue when a read from a disk server can continue. Without a server,
    /// there is no event. The events exist early for the same reason.
    fetch_events: Vec<Arc<Event>>,
    /// Whether the current session may drop the reads that wait for a disk server when it stops.
    is_abandoned: Arc<AtomicBool>,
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
            is_abandoned: Arc::default(),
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
        let sector_count = self.storage().disk.sector_count();
        let configuration = BlockConfiguration::new(sector_count, self.announced_queue_count());
        read_registers(configuration.as_bytes(), offset, data);
    }

    fn readable_registers(&self, features: u64) -> usize {
        BlockConfiguration::readable_size(features)
    }

    fn runner(&self) -> &SessionRunner {
        &self.runner
    }

    fn start(&self, session: Session) {
        *self.signal.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(Arc::clone(&session.signal));
        self.announce_size();
        self.is_abandoned.store(false, Ordering::Release);
        let storage = self.storage();
        let count = session.queues.len();
        let overlaid = storage.disk.overlay().filter(|_| count > 0);
        let overlaid = overlaid.map(|file| Overlaid::for_queues(file, count, &self.commit_wakeups));
        let overlaid = match overlaid.transpose() {
            Ok(overlaid) => overlaid.unwrap_or_default(),
            Err(error) => {
                log::error!("cannot start disk {}: {error}", storage.disk.id());
                session.signal.report_broken();
                return;
            }
        };
        let started = overlaid.first().map(Overlaid::without_queue);
        let mut overlaid = overlaid.into_iter();
        let mut claims =
            QueueClaims::for_queues(&storage.disk, count, &self.commit_wakeups).into_iter();
        let mut fetching = self.fetch_events.iter();
        let mut counters = self.counters.iter();
        self.runner.start_each(session, |session, sources| {
            let resources = QueueResources {
                overlaid: overlaid.next(),
                claims: claims.next(),
                formatted: FormattedReads::new(&storage),
                fetching: fetching.next().map(|event| {
                    let is_abandoned = Arc::clone(&self.is_abandoned);
                    Fetching::new(&storage.disk, Arc::clone(event), is_abandoned)
                }),
                counters: counters.next().map_or_default(Arc::clone),
            };
            let (storage, limits) = (Arc::clone(&storage), self.limits.clone());
            BlockTask::new(session, storage, resources, limits, sources)
        });
        drop(overlaid);
        // The tasks return the overlay when they end. If the host could not start any of them, the
        // disk would otherwise stay unusable after a reset by the driver.
        if let Some((file, started)) = storage.disk.overlay().zip(started) {
            started.put_back(file);
        }
    }

    /// Drops the reads that wait for a disk server. The host completes all other requests.
    fn abandon_requests(&self) {
        self.is_abandoned.store(true, Ordering::Release);
        // The tasks may be stopping already.
        for event in &self.fetch_events {
            event.signal();
        }
    }

    fn forget_driver(&self) {
        self.signal
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

/// Returns this number of events.
fn events(count: usize) -> Result<Vec<Arc<Event>>, DiskError> {
    let events = (0..count).map(|_| Event::new().map(Arc::new));
    events.collect::<Result<_, _>>().map_err(DiskError::Event)
}

#[cfg(test)]
mod tests;
