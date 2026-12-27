//! The file of an overlay.
//!
//! The tasks that serve the queues of the disk have exclusive use of the state of the overlay. The
//! last task that stops returns the state here. Only then can another thread commit the overlay.
//!
//! A fork of the VM freezes its overlay, which becomes a layer of the disks of the parent and its
//! children. A guest that has taken over one VM process must not be able to change this layer. The
//! other processes therefore receive a read-only descriptor. It is opened at the start, because a
//! confined process cannot open files.

use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_image::{ImageAccess, ImageError, check_same, lock, once_free};
use kiln_overlay::{
    ChangesSince, Layers, Overlay, OverlayError, OverlaySize, SnapshotBasis, WhenNew,
};
use rustix::fs::{OFlags, fcntl_getfl};

use crate::DiskError;
use crate::copy_guard::CopyGuard;
use crate::saving::DiskCopy;
use crate::settling::{Settler, Settling, SettlingSender};

/// The mode of an overlay file. Only the owner can access the writes of the guest.
pub(crate) const MODE: u32 = 0o600;

/// The open file of a writable overlay. It is locked while it is open.
#[derive(Debug)]
struct OpenFile {
    /// The descriptor for the guest's writes.
    writable: Arc<File>,
    /// The descriptor for the users of the layer after a freeze.
    readable: Arc<File>,
}

impl OpenFile {
    /// Opens the file with `options`.
    fn open(path: &Path, options: &mut OpenOptions) -> Result<Self, DiskError> {
        let options = options.read(true).write(true).mode(MODE);
        let writable = options.open(path).map_err(ImageError::Open)?;
        let readable = File::open(path).map_err(ImageError::Open)?;
        check_same(&writable, &readable)?;
        once_free(|| lock(&writable, ImageAccess::ReadWrite))?;
        Ok(Self {
            writable: Arc::new(writable),
            readable: Arc::new(readable),
        })
    }

    /// Checks and locks a file that another process has opened twice: once for reading and writing,
    /// and once for reading only. This method does not wait for the lock, because a confined thread
    /// may not sleep.
    fn from_passed(writable: File, readable: File) -> Result<Self, DiskError> {
        let access = |file: &File| fcntl_getfl(file).map(|flags| flags & OFlags::ACCMODE);
        let accesses = access(&writable).and_then(|write| Ok((write, access(&readable)?)));
        let accesses = accesses.map_err(|error| ImageError::Open(error.into()))?;
        let metadata = writable.metadata().map_err(ImageError::Open)?;
        if accesses != (OFlags::RDWR, OFlags::RDONLY) || !metadata.is_file() {
            return Err(DiskError::NotAPassedOverlay);
        }
        check_same(&writable, &readable)?;
        lock(&writable, ImageAccess::ReadWrite)?;
        Ok(Self {
            writable: Arc::new(writable),
            readable: Arc::new(readable),
        })
    }
}

/// The location of an overlay, which determines its lifetime.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OverlayLocation {
    /// A file that persists after the end of the VM.
    File(PathBuf),
    /// An unnamed file on the file system of this directory. The kernel deletes it when the last
    /// process closes it.
    Temporary(PathBuf),
}

/// The lifetime of an overlay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Lifetime {
    /// The overlay persists, so flushed data must be durable.
    Kept,
    /// The overlay is deleted with the VM, so neither its data nor its map needs to be durable.
    Temporary,
}

/// A new overlay for a disk of a VM that is about to be forked. The process that requests the fork
/// creates it, because the confined VM process cannot open files.
#[derive(Debug)]
pub struct NewOverlay {
    /// The location.
    location: OverlayLocation,
    /// The empty file.
    file: OpenFile,
}

impl NewOverlay {
    /// Creates the file, which must not exist. The caller must remove it if it stays unused.
    ///
    /// # Errors
    ///
    /// Fails if the path exists or the host refuses the file.
    pub fn create(path: &Path) -> Result<Self, DiskError> {
        Ok(Self {
            location: OverlayLocation::File(path.to_owned()),
            file: OpenFile::open(path, OpenOptions::new().create_new(true))?,
        })
    }

    /// Creates an unnamed file on the file system of this directory.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the file.
    pub fn create_temporary(directory: &Path) -> Result<Self, DiskError> {
        // The file has a name for a moment, because not all file systems support `O_TMPFILE`. The
        // random seed of a hash table makes the name unique.
        let number = RandomState::new().hash_one(process::id());
        let path = directory.join(format!(".kiln-overlay-{number:016x}"));
        let file = OpenFile::open(&path, OpenOptions::new().create_new(true))?;
        fs::remove_file(&path).map_err(ImageError::Open)?;
        Ok(Self {
            location: OverlayLocation::Temporary(directory.to_owned()),
            file,
        })
    }

    /// Returns the overlay in a new file that another process has opened twice: once for reading
    /// and writing, and once for reading only. Children of the VM receive the second descriptor, so
    /// they cannot change the content for others.
    ///
    /// # Errors
    ///
    /// Fails if the descriptors do not match this description, or if the file is not empty.
    pub fn from_files(
        location: OverlayLocation,
        writable: File,
        readable: File,
    ) -> Result<Self, DiskError> {
        let PassedOverlay { location, file } =
            PassedOverlay::from_files(location, writable, readable)?;
        let metadata = file.writable.metadata().map_err(ImageError::Open)?;
        if metadata.len() != 0 {
            return Err(DiskError::NotANewOverlay);
        }
        Ok(Self { location, file })
    }

    /// Returns the writable and the read-only descriptor, to be sent to the VM process.
    #[must_use]
    pub fn files(&self) -> (&File, &File) {
        (&self.file.writable, &self.file.readable)
    }

    /// Returns the location.
    #[must_use]
    pub fn location(&self) -> &OverlayLocation {
        &self.location
    }
}

/// An overlay that another process has opened, for a new disk of a confined VM process.
#[derive(Debug)]
pub struct PassedOverlay {
    /// The location.
    location: OverlayLocation,
    /// The file, which can contain the writes of an earlier guest.
    file: OpenFile,
}

impl PassedOverlay {
    /// Returns the overlay in a file that is open twice: once for reading and writing, and once for
    /// reading only.
    ///
    /// # Errors
    ///
    /// Fails if the descriptors do not match this description, or if another VM uses the file.
    pub fn from_files(
        location: OverlayLocation,
        writable: File,
        readable: File,
    ) -> Result<Self, DiskError> {
        let file = OpenFile::from_passed(writable, readable)?;
        Ok(Self { location, file })
    }
}

impl OverlayLocation {
    /// Returns the lifetime of an overlay at this location.
    fn lifetime(&self) -> Lifetime {
        match self {
            Self::File(_) => Lifetime::Kept,
            Self::Temporary(_) => Lifetime::Temporary,
        }
    }
}

/// The file of an overlay and the state of the overlay.
#[derive(Debug)]
pub(crate) struct OverlayFile {
    /// The file.
    file: OpenFile,
    /// The size of the disk, which can grow while a driver uses it.
    size: OverlaySize,
    /// The state of the overlay, unless a driver uses the disk.
    spare: Mutex<Option<Overlay>>,
    /// The lifetime of the file.
    lifetime: Lifetime,
    /// The state of the layer below, if its freeze was not complete when this overlay was created.
    below: Option<Settling>,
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
        min_sector_count: u64,
        layers: Layers,
        when_new: WhenNew,
    ) -> Result<Self, DiskError> {
        check_kind(path)?;
        let mut options = OpenOptions::new();
        let options = options.create(when_new == WhenNew::Create).truncate(false);
        let file = OpenFile::open(path, options)?;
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
            lifetime,
            below,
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
        let copy = DiskCopy::new(layer, Arc::clone(&self.file.readable), layers);
        copy.map_err(DiskError::Event)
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
        let overlay = spare.take().ok_or(DiskError::NotShareable)?;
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
            below: self.below.clone(),
            sender,
        })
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

    /// Returns the state. No request may be in flight.
    pub(crate) fn put_back(&self, overlay: Overlay) {
        *self.spare() = Some(overlay);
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
        // Not the writable descriptor: see `disk_writer`.
        self.file.readable.sync_all()?;
        match &mut *self.spare() {
            Some(known) if is_wanted() => known.commit(&self.file.writable),
            _ => Ok(()),
        }
    }
}

impl AsFd for OverlayFile {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.writable.as_fd()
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
