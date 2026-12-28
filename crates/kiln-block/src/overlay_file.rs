//! The file of an overlay.
//!
//! The tasks that serve the queues of the disk have exclusive use of the state of the overlay. The
//! last task that stops returns the state here. Only then can another thread commit the overlay.
//!
//! A fork of the VM freezes its overlay, which becomes a layer of the disks of the parent and its
//! children. A guest that has taken over one VM process must not be able to change this layer. The
//! other processes therefore receive a read-only descriptor. It is opened at the start, because a
//! confined process cannot open files.

mod open_file;

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use kiln_image::{Alignment, ImageAccess, ImageError, PageCache, lock};
use kiln_overlay::{
    ChangesSince, Layers, Overlay, OverlayError, OverlaySize, SnapshotBasis, StepOutcome,
    SyncFailed, WhenNew,
};

use crate::DiskError;
use crate::copy_guard::CopyGuard;
use crate::disk_source::DiskSource;
use crate::disk_transfer::DiskTransfer;
use crate::overlaid::SharedOverlay;
use crate::saving::DiskCopy;
use crate::settling::{Settler, Settling, SettlingSender};
use open_file::OpenFile;
pub(crate) use open_file::{Lifetime, MODE};
pub use open_file::{NewOverlay, OverlayLocation, PassedOverlay};

/// The file of an overlay and the state of the overlay.
#[derive(Debug)]
pub(crate) struct OverlayFile {
    /// The file.
    file: OpenFile,
    /// The size of the disk, which can grow while a driver uses it.
    size: OverlaySize,
    /// The state of the overlay, unless a driver uses the disk.
    spare: Mutex<Option<Overlay>>,
    /// The state of the overlay while a driver uses the disk. A thread that locks both this field
    /// and `spare` locks this one first.
    in_use: Mutex<Weak<SharedOverlay>>,
    /// The lifetime of the file.
    lifetime: Lifetime,
    /// The state of the layer below, if its freeze was not complete when this overlay was created.
    below: Option<Settling>,
    /// Whether the last session has left a sync through the writable descriptor in flight. Linux
    /// reports a write error once for each descriptor, so another sync through this descriptor can
    /// succeed although data was lost.
    has_earlier_sync: AtomicBool,
    /// Whether a sync through the read-only descriptor has failed, so that this descriptor does not
    /// report the error again.
    has_failed_sync: AtomicBool,
    /// Whether the overlay is frozen, and therefore a layer.
    is_frozen: AtomicBool,
    /// Orders writes and the copy of the overlay for a snapshot.
    guard: Mutex<Option<CopyGuard>>,
}

impl OverlayFile {
    /// Opens the overlay of a disk with `layers`, and extends the disk to `min_sector_count` if it
    /// is smaller. If `when_new` permits, the overlay is created if it does not exist.
    pub(crate) fn open(
        path: &Path,
        page_cache: PageCache,
        min_sector_count: u64,
        layers: Layers,
        when_new: WhenNew,
    ) -> Result<Self, DiskError> {
        check_kind(path)?;
        let mut options = OpenOptions::new();
        let options = options.create(when_new == WhenNew::Create).truncate(false);
        let file = OpenFile::open(path, options, page_cache)?;
        Self::with_disk(file, Lifetime::Kept, min_sector_count, layers, when_new)
    }

    /// Returns the overlay in passed files, like [`Self::open`].
    pub(crate) fn from_passed(
        passed: PassedOverlay,
        min_sector_count: u64,
        layers: Layers,
    ) -> Result<Self, DiskError> {
        let PassedOverlay { location, file } = passed;
        let lifetime = location.lifetime();
        Self::with_disk(file, lifetime, min_sector_count, layers, WhenNew::Create)
    }

    /// Reads the overlay of a disk with `layers`, and extends the disk to `min_sector_count` if it
    /// is smaller.
    fn with_disk(
        file: OpenFile,
        lifetime: Lifetime,
        min_sector_count: u64,
        layers: Layers,
        when_new: WhenNew,
    ) -> Result<Self, DiskError> {
        let overlay = Overlay::open(&file.writable, min_sector_count, layers, when_new)?;
        let min_sector_count = min_sector_count.max(overlay.layers().sector_count());
        if overlay.size().sector_count() < min_sector_count {
            overlay.size().grow(min_sector_count, &file.writable)?;
        }
        Ok(Self::with_file(file, overlay, lifetime, None))
    }

    /// Returns a new overlay. `below` is the state of the highest layer. A temporary overlay does
    /// not need it.
    pub(crate) fn new(
        new: NewOverlay,
        sector_count: u64,
        layers: Layers,
        below: Option<Settling>,
    ) -> Result<Self, DiskError> {
        let lifetime = new.location.lifetime();
        let file = &new.file.writable;
        let overlay = Overlay::open(file, sector_count, layers, WhenNew::Create)?;
        let below = below.filter(|_| lifetime == Lifetime::Kept);
        Ok(Self::with_file(new.file, overlay, lifetime, below))
    }

    /// Returns the overlay in this file.
    fn with_file(
        file: OpenFile,
        overlay: Overlay,
        lifetime: Lifetime,
        below: Option<Settling>,
    ) -> Self {
        Self {
            file,
            size: overlay.size().clone(),
            spare: Mutex::new(Some(overlay)),
            in_use: Mutex::default(),
            lifetime,
            below,
            has_earlier_sync: AtomicBool::new(false),
            has_failed_sync: AtomicBool::new(false),
            is_frozen: AtomicBool::new(false),
            guard: Mutex::new(None),
        }
    }

    /// Returns the copy of the disk for a snapshot. `layers` are the files of its layers, of which
    /// `listed_count` are in the spec.
    ///
    /// # Errors
    ///
    /// Fails if a driver uses the disk, or if a disk could not have the resulting layers.
    pub(crate) fn copy(
        &self,
        layers: Vec<Arc<File>>,
        listed_count: usize,
        basis: SnapshotBasis,
    ) -> Result<DiskCopy, DiskError> {
        let spare = self.spare();
        let overlay = spare.as_ref().ok_or(DiskError::Busy)?;
        let layer = overlay.snapshot_layer(listed_count, basis)?;
        DiskCopy::new(layer, self.source(layers)).map_err(DiskError::Event)
    }

    /// Starts to copy the disk to another host. `layers` are the files of its layers, of which
    /// `listed_count` are in the spec.
    ///
    /// # Errors
    ///
    /// Fails if the state is not accessible, or if the storage has lost data.
    pub(crate) fn begin_transfer(
        &self,
        layers: Vec<Arc<File>>,
        listed_count: usize,
    ) -> Result<DiskTransfer, DiskError> {
        self.check_readable_syncs()?;
        let mut sectors = self.with_state(Overlay::begin_transfer)??;
        sectors.add_all_above(listed_count);
        Ok(DiskTransfer::new(sectors, self.source(layers)))
    }

    /// Returns the files from which the disk is copied.
    fn source(&self, layers: Vec<Arc<File>>) -> DiskSource {
        DiskSource {
            overlay: Arc::clone(&self.file.readable),
            layers,
        }
    }

    /// Checks that no sync has failed. The device must be at rest.
    ///
    /// # Errors
    ///
    /// Fails if the storage has lost data, or if a driver uses the disk.
    pub(crate) fn check_syncs(&self) -> Result<(), DiskError> {
        self.check_readable_syncs()?;
        Ok(self.with_state(|overlay| overlay.check_syncs())??)
    }

    /// Checks that no sync through the read-only descriptor has failed.
    fn check_readable_syncs(&self) -> Result<(), DiskError> {
        if self.has_failed_sync.load(Ordering::Relaxed) {
            return Err(OverlayError::from(io::Error::other(SyncFailed)).into());
        }
        Ok(())
    }

    /// Makes the next driver observe the guard of a copy.
    pub(crate) fn guard_copy(&self, guard: CopyGuard) {
        *self.guard.lock().unwrap_or_else(PoisonError::into_inner) = Some(guard);
    }

    /// Returns the guard of the current copy, if there is one.
    pub(crate) fn copy_guard(&self) -> Option<CopyGuard> {
        let mut guard = self.guard.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = guard.take_if(|guard| guard.has_ended());
        guard.clone()
    }

    /// Returns the changes since the last snapshot, if they are tracked.
    pub(crate) fn changes(&self) -> Option<ChangesSince> {
        self.spare().as_ref()?.changes().cloned()
    }

    /// Continues the change tracking from `changes`, or stops it.
    pub(crate) fn set_changes(&self, changes: Option<ChangesSince>) {
        // While a driver has the state, its writes would be missing in `changes`.
        if let Some(overlay) = &mut *self.spare() {
            overlay.set_changes(changes);
        }
    }

    /// Starts the change tracking for a restored disk. `listed_count` of its layers are in the
    /// spec.
    pub(crate) fn count_changes_since_restore(&self, listed_count: usize) {
        if let Some(overlay) = &mut *self.spare() {
            overlay.count_changes_since_restore(listed_count);
        }
    }

    /// Returns whether the overlay is empty.
    pub(crate) fn is_empty(&self) -> bool {
        self.spare().as_ref().is_some_and(Overlay::is_empty)
    }

    /// Returns the layers for an overlay on top of this one, and the file of the highest layer.
    /// Returns nothing if this overlay is empty, because the layers below are then sufficient.
    ///
    /// # Errors
    ///
    /// Fails if a driver uses the disk, or if there are too many layers.
    pub(crate) fn as_layer(&self) -> Result<Option<(Layers, Arc<File>)>, DiskError> {
        let spare = self.spare();
        let overlay = spare.as_ref().ok_or(DiskError::NotShareable)?;
        if overlay.is_empty() {
            return Ok(None);
        }
        let layers = overlay.to_layers()?;
        Ok(Some((layers, Arc::clone(&self.file.readable))))
    }

    /// Returns the layers below this overlay, which must be empty.
    ///
    /// # Errors
    ///
    /// Fails if the overlay is not empty, or if a driver uses the disk.
    pub(crate) fn layers(&self) -> Result<Layers, DiskError> {
        let spare = self.spare();
        let empty = spare.as_ref().filter(|overlay| overlay.is_empty());
        let overlay = empty.ok_or(DiskError::NotShareable)?;
        Ok(overlay.layers().clone())
    }

    /// Returns the layers below this overlay without the lowest `count` ones.
    ///
    /// # Errors
    ///
    /// Fails if a driver uses the disk.
    pub(crate) fn layers_above_lowest(&self, count: usize) -> Result<Layers, DiskError> {
        let spare = self.spare();
        let overlay = spare.as_ref().ok_or(DiskError::Busy)?;
        Ok(overlay.layers().above_lowest(count))
    }

    /// Returns the layers below this overlay with the lowest `count` ones replaced by a merged
    /// layer.
    ///
    /// # Errors
    ///
    /// Fails if a driver uses the disk, or if the file does not contain exactly these layers.
    pub(crate) fn layers_with_merged(
        &self,
        count: usize,
        merged: &File,
    ) -> Result<Layers, DiskError> {
        let spare = self.spare();
        let overlay = spare.as_ref().ok_or(DiskError::Busy)?;
        Ok(overlay.layers().with_lowest_merged(count, merged)?)
    }

    /// Replaces the layers below this overlay with others that have the same content.
    ///
    /// # Errors
    ///
    /// Fails without an effect if a driver uses the disk, or if the content differs.
    pub(crate) fn replace_layers(&self, layers: Layers) -> Result<(), DiskError> {
        let mut spare = self.spare();
        let overlay = spare.as_mut().ok_or(DiskError::Busy)?;
        Ok(overlay.replace_layers(layers)?)
    }

    /// Checks that a new overlay can be on top of this one.
    ///
    /// # Errors
    ///
    /// Fails if the new overlay has a longer lifetime.
    pub(crate) fn check_on_top(&self, new: &NewOverlay) -> Result<(), DiskError> {
        match (self.lifetime, new.location.lifetime()) {
            (Lifetime::Temporary, Lifetime::Kept) => Err(DiskError::KeptOnTemporary),
            _ => Ok(()),
        }
    }

    /// Ends all writes to the overlay, and returns the [`Settler`] that makes it durable and
    /// reports this through `sender`. Other processes may read the overlay from now on.
    ///
    /// # Errors
    ///
    /// Fails if the frozen state cannot be written, or if a driver uses the disk. The overlay then
    /// stays writable.
    pub(crate) fn freeze(&self, sender: SettlingSender) -> Result<Settler, DiskError> {
        let mut spare = self.spare();
        let overlay = spare.as_ref().ok_or(DiskError::NotShareable)?;
        let begun = overlay.begin_freeze(&self.file.writable);
        begun.map_err(|error| DiskError::Overlay(error.into()))?;
        let mut overlay = spare.take().ok_or(DiskError::NotShareable)?;
        let has_earlier_sync = self.has_earlier_sync();
        if has_earlier_sync && self.has_failed_sync.load(Ordering::Relaxed) {
            // Neither descriptor may report the errors of the data so far.
            record_failed_sync(&mut overlay);
        }
        // Only the writable descriptor has a lock, and it will be closed.
        for file in [&self.file.writable, &self.file.readable] {
            if let Err(error) = lock(file, ImageAccess::ReadOnly) {
                log::warn!("cannot lock a frozen overlay: {error}");
            }
        }
        self.is_frozen.store(true, Ordering::Relaxed);
        Ok(Settler {
            overlay,
            file: Arc::clone(&self.file.writable),
            checked: has_earlier_sync.then(|| Arc::clone(&self.file.readable)),
            below: self.below.clone(),
            sender,
        })
    }

    /// Returns the alignment of requests, if the overlay bypasses the page cache of the host.
    pub(crate) fn alignment(&self) -> Option<Alignment> {
        self.file.alignment
    }

    /// Returns the size of the disk in sectors.
    pub(crate) fn sector_count(&self) -> u64 {
        self.size.sector_count()
    }

    /// Extends the disk, also while a driver uses it.
    ///
    /// # Errors
    ///
    /// Fails if the disk would become smaller, if the overlay does not support the size, or if the
    /// file cannot be written.
    pub(crate) fn grow(&self, sector_count: u64) -> Result<(), OverlayError> {
        self.size.grow(sector_count, &self.file.writable)
    }

    /// Takes the state of the overlay, to serve a driver.
    ///
    /// # Errors
    ///
    /// Fails if the previous driver has not returned it.
    pub(crate) fn take(&self) -> io::Result<Overlay> {
        let overlay = self.spare().take();
        overlay.ok_or_else(|| io::Error::other("the previous driver still has requests in flight"))
    }

    /// Returns the state. No request may be in flight, except a sync if `has_earlier_sync` is true.
    pub(crate) fn put_back(&self, overlay: Overlay, has_earlier_sync: bool) {
        let mut spare = self.spare();
        self.has_earlier_sync
            .store(has_earlier_sync, Ordering::Relaxed);
        *spare = Some(overlay);
    }

    /// Locks the reference to the state that the queues of a driver share. While the lock is held,
    /// [`Self::with_state`] has no reference to that state.
    pub(crate) fn in_use(&self) -> MutexGuard<'_, Weak<SharedOverlay>> {
        self.in_use.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Calls `access` with the state of the overlay, also while a driver uses the disk. The I/O of
    /// the driver waits in the meantime.
    ///
    /// # Errors
    ///
    /// Fails if a driver has not returned the state.
    pub(crate) fn with_state<T>(
        &self,
        access: impl FnOnce(&mut Overlay) -> T,
    ) -> Result<T, DiskError> {
        let in_use = self.in_use();
        if let Some(overlay) = &mut *self.spare() {
            return Ok(access(overlay));
        }
        let shared = in_use.upgrade().ok_or(DiskError::Busy)?;
        let result = shared.with_overlay(access);
        // The queues can return the state only if they have the last references.
        drop(shared);
        drop(in_use);
        Ok(result)
    }

    /// Returns whether the last session has left a sync in flight.
    pub(crate) fn has_earlier_sync(&self) -> bool {
        self.has_earlier_sync.load(Ordering::Relaxed)
    }

    /// Records the end of the sync that the last session has left in flight. After a failure, no
    /// commit succeeds. No driver may use the disk.
    pub(crate) fn end_earlier_sync(&self, is_done: bool) {
        if let (false, Some(overlay)) = (is_done, &mut *self.spare()) {
            record_failed_sync(overlay);
        }
        self.has_earlier_sync.store(false, Ordering::Relaxed);
    }

    /// Returns the read-only descriptor for users of the layer.
    pub(crate) fn readable(&self) -> BorrowedFd<'_> {
        self.file.readable.as_fd()
    }

    /// Returns the lifetime.
    pub(crate) fn lifetime(&self) -> Lifetime {
        self.lifetime
    }

    /// Returns the state of the layer below, unless it was durable from the start.
    pub(crate) fn below(&self) -> Option<&Settling> {
        self.below.as_ref()
    }

    /// Unlocks the file for other VMs, although a ring may keep it open for a while.
    pub(crate) fn release(&self) -> io::Result<()> {
        if self.is_frozen.load(Ordering::Relaxed) {
            // The settler shares this lock.
            return Ok(());
        }
        self.file.writable.unlock()
    }

    /// Locks the file again after [`Self::release`], without a wait.
    pub(crate) fn lock_again(&self) -> Result<(), ImageError> {
        if self.is_frozen.load(Ordering::Relaxed) {
            return Ok(());
        }
        lock(&self.file.writable, ImageAccess::ReadWrite)
    }

    /// Returns the state of the overlay, or nothing while a driver uses the disk.
    fn spare(&self) -> MutexGuard<'_, Option<Overlay>> {
        self.spare.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns whether the file lacks changes of the map.
    pub(crate) fn is_behind(&self) -> bool {
        self.spare().as_ref().is_some_and(Overlay::has_changes)
    }

    /// Makes the data and then the map durable. Stops between the two if `is_wanted` returns false.
    pub(crate) fn write_known(&self, is_wanted: impl Fn() -> bool) -> io::Result<()> {
        self.sync_readable()?;
        match &mut *self.spare() {
            Some(known) if is_wanted() => known.commit(&self.file.writable)?,
            _ => return Ok(()),
        }
        if self.has_earlier_sync() {
            // It may have consumed an error of the map.
            self.sync_readable()?;
        }
        Ok(())
    }

    /// Makes all content of the file durable. This does not use the writable descriptor: see
    /// `disk_writer`.
    fn sync_readable(&self) -> io::Result<()> {
        let synced = self.file.readable.sync_all();
        synced.inspect_err(|_| self.has_failed_sync.store(true, Ordering::Relaxed))
    }
}

impl AsFd for OverlayFile {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.writable.as_fd()
    }
}

/// Records the failure of a sync that was not a step of the current commit. No later commit
/// succeeds, as after a failed step. No commit may be active.
pub(crate) fn record_failed_sync(overlay: &mut Overlay) {
    // The first step of every commit is a sync.
    if overlay.begin_commit().is_ok() && overlay.next_step().is_some() {
        overlay.end_step(StepOutcome::Failed);
    }
}

/// Checks the type of an overlay file before the open, because the open of a FIFO can block
/// forever.
pub(crate) fn check_kind(path: &Path) -> Result<(), DiskError> {
    match fs::metadata(path) {
        Ok(metadata) if !metadata.is_file() => Err(DiskError::OverlayNotAFile),
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(ImageError::Open(error).into())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests;
