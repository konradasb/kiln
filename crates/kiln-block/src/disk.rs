//! The content of a disk: a file or block device, optionally with an overlay for the writes.

mod layering;
mod opening;
#[cfg(target_os = "macos")]
pub(crate) mod parts;

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use kiln_event::Event;
use kiln_image::{Alignment, FlushState, Image, ImageAccess, ImagePlace};
use kiln_image_formats::ImageFormat;
use kiln_overlay::{ChangesSince, OverlayOutline, SnapshotBasis};
use kiln_served_image::{ServedImage, ServerError};
use kiln_units::ByteSize;

use crate::disk_error::DiskError;
use crate::disk_file::DiskFile;
use crate::disk_transfer::DiskTransfer;
use crate::disk_writer::{DiskWriter, WrittenTo};
use crate::formatted_image::FormattedImage;
use crate::layer_files::OpenLayer;
use crate::overlay_file::{Lifetime, OverlayFile};
use crate::saving::DiskCopy;
use crate::system::is_in_memory;
use crate::system::rings::RingSupply;

/// The size of a sector. Requests use sectors as their unit.
pub(crate) const SECTOR_SIZE: u64 = kiln_overlay::SECTOR_SIZE;

/// A disk image or block device. If the disk has an overlay, the overlay contains all writes.
#[derive(Debug)]
pub struct Disk {
    /// The base, with the access of the guest to it or, with an overlay, to the disk.
    image: Image,
    /// The layout of a base that is not raw.
    formatted: Option<Arc<FormattedImage>>,
    /// The disk server that writes the base, if it does so on demand.
    server: Option<Arc<ServedImage>>,
    /// The overlay, which receives all writes of the guest.
    overlay: Option<Arc<OverlayFile>>,
    /// The frozen layers between the base and the overlay, the lowest first. Only layers in the
    /// VM's spec can come from a disk server.
    layers: Vec<OpenLayer>,
    /// The number of lowest layers that are in the VM's spec. The others are from a snapshot, or
    /// were temporary overlays.
    listed_layer_count: usize,
    /// The number of sectors of the base. Only [`Self::resize`] changes it, and only without an
    /// overlay. Relaxed ordering is sufficient, because the guest is notified after the change.
    base_sector_count: AtomicU64,
    /// The minimum number of sectors of a disk with an overlay.
    min_sector_count: u64,
    /// The serial number that the guest reads.
    id: String,
    /// Whether other processes share the open files, and with them the locks. An unlock would then
    /// affect all of these processes.
    is_shared: AtomicBool,
    /// Whether another [`Disk`] of this process has taken over the overlay, and with it the lock.
    has_passed_overlay_on: AtomicBool,
}

impl Disk {
    /// Starts a thread for the connection of each image and layer that comes from a disk server.
    /// `stop_vm` is called with the path of the socket if a read exceeds the timeout, and the
    /// settings of the server require a stop of the VM. `rings` provides new connections if this
    /// process may not connect to the server.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub fn start_fetching(
        &self,
        stop_vm: impl Fn(&Path, ServerError) + Send + Sync + 'static,
        rings: &Arc<RingSupply>,
    ) -> Result<(), DiskError> {
        let stop_vm = Arc::new(stop_vm);
        for (_, server) in self.servers() {
            let (stop_vm, socket) = (Arc::clone(&stop_vm), server.socket().to_owned());
            let stop_vm = Box::new(move |error| stop_vm(&socket, error));
            let rings = Arc::clone(rings);
            let connector = Box::new(move |directory: BorrowedFd<'_>, name: &OsStr| {
                rings.connect(directory, name)
            });
            let started = server.start(stop_vm, connector);
            started.map_err(DiskError::ServerThread)?;
        }
        Ok(())
    }

    /// Unlocks the disk for other VMs, although a ring may keep its file open for a while.
    pub(crate) fn release(&mut self) -> io::Result<()> {
        self.image.release_claim();
        if let Some(overlay) = &self.overlay
            && !self.has_passed_overlay_on.load(Ordering::Relaxed)
        {
            overlay.release()?;
        }
        if self.is_shared.load(Ordering::Relaxed) {
            return Ok(());
        }
        self.image.unlock()
    }

    /// Unlocks the files of a disk at rest for a VM on another host, or on this one. The claim of a
    /// block device on this host remains, because a confined thread could not make it again.
    pub(crate) fn unlock(&self) -> io::Result<()> {
        if let Some(overlay) = &self.overlay {
            overlay.release()?;
        }
        self.image.unlock_for_successor()
    }

    /// Locks the files again after [`Self::unlock`], without a wait. Fails if another VM uses one
    /// of them.
    pub(crate) fn lock_again(&self) -> Result<(), DiskError> {
        if let Some(overlay) = &self.overlay {
            overlay.lock_again()?;
        }
        Ok(self.image.lock_again()?)
    }

    /// Keeps the disk locked until this process ends.
    pub(crate) fn keep_from_others(&mut self) {
        self.image.keep_claimed();
    }

    /// Records a failed flush of a disk without an overlay, which the guest learns of.
    pub(crate) fn note_failed_flush(&self) {
        self.image.note_failed_flush();
    }

    /// Records the failure of a flush of a disk without an overlay, if the guest receives no
    /// response.
    pub(crate) fn note_unanswered_failure(&self) {
        self.image.note_unanswered_failure();
    }

    /// Checks after a successful flush of a disk without an overlay that neither a failed sync of
    /// the VMM nor a flush without a response has consumed its error. While this is unconfirmed,
    /// `wakeup` is signalled when the task must check again.
    pub(crate) fn check_flush(&self, wakeup: Option<&Arc<Event>>) -> io::Result<FlushState> {
        self.image.check_flush(wakeup)
    }

    /// Returns whether a flush can be unconfirmed: see [`Self::check_flush`].
    pub(crate) fn shares_open_file(&self) -> bool {
        self.image.shares_open_file()
    }

    /// Checks that neither a sync of the VMM nor a flush of a disk without an overlay has failed.
    pub(crate) fn check_syncs(&self) -> io::Result<()> {
        self.image.check_syncs()
    }

    /// Returns all open files of the disk.
    pub fn files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        let overlay = self.overlay.iter().map(|overlay| overlay.readable());
        let below = self.overlay.iter().filter_map(|overlay| overlay.below());
        let below = below.map(AsFd::as_fd);
        let servers = self.servers().filter_map(|(_, server)| server.directory());
        let synced = self
            .image
            .synced_file()
            .into_iter()
            .map(|file| file.as_fd());
        self.served_files()
            .chain(synced)
            .chain(overlay)
            .chain(below)
            .chain(servers)
    }

    /// Returns the files for requests: the base, the overlay if there is one, the layers, and the
    /// files that the image refers to.
    pub(crate) fn served_files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        let overlay = self.overlay.iter().map(|overlay| overlay.as_fd());
        let layers = self.layers.iter().map(|layer| layer.file.as_fd());
        let base = self.image.file().as_fd();
        let formatted = self.formatted.iter();
        let referenced = formatted.flat_map(|formatted| formatted.referenced_files());
        [base]
            .into_iter()
            .chain(overlay)
            .chain(layers)
            .chain(referenced)
    }

    /// Returns the layout of a base that is not raw, and the index of its first referenced file
    /// among the served files.
    pub(crate) fn formatted(&self) -> Option<(&Arc<FormattedImage>, usize)> {
        let formatted = self.formatted.as_ref()?;
        let overlay_count = usize::from(self.overlay.is_some());
        let first = self.layers.len().saturating_add(overlay_count);
        Some((formatted, first.saturating_add(1)))
    }

    /// Returns the alignment that suits all files of the disk, if they bypass the page cache of the
    /// host.
    pub(crate) fn alignment(&self) -> Option<Alignment> {
        let overlay = self
            .overlay
            .iter()
            .filter_map(|overlay| overlay.alignment());
        let layers = self.layers.iter().filter_map(|layer| layer.alignment);
        let formatted = self.formatted.iter();
        let referenced = formatted.flat_map(|formatted| formatted.alignments());
        let files = self.image.alignment().into_iter().chain(overlay);
        files
            .chain(layers)
            .chain(referenced)
            .reduce(Alignment::coarser)
    }

    /// Returns whether the worker has to decode parts of the image, which takes long.
    pub(crate) fn has_encoded_parts(&self) -> bool {
        let formatted = self.formatted.as_ref();
        formatted.is_some_and(|formatted| formatted.map().has_blocks())
    }

    /// Returns whether the guest writes to a file whose content is in the page cache and is written
    /// to storage later.
    pub(crate) fn has_storage_for_writes(&self) -> bool {
        let written = match (&self.overlay, self.image.access()) {
            (Some(overlay), _) => overlay.as_fd(),
            (None, ImageAccess::ReadWrite) => self.image.file().as_fd(),
            (None, ImageAccess::ReadOnly) => return false,
        };
        self.alignment().is_none() && !is_in_memory(written)
    }

    /// Returns the files that disk servers write on demand.
    pub(crate) fn servers(&self) -> impl Iterator<Item = (DiskFile, &Arc<ServedImage>)> {
        let base = self.server.iter().map(|server| (DiskFile::Base, server));
        let layers = self.layers.iter().enumerate();
        let layers = layers.filter_map(|(number, layer)| {
            let server = layer.server.as_ref()?;
            Some((DiskFile::Layer(number), server))
        });
        base.chain(layers)
    }

    /// Returns the overlay, if there is one.
    pub(crate) fn overlay(&self) -> Option<&OverlayFile> {
        self.overlay.as_deref()
    }

    /// Returns the writer that makes the guest's writes durable. A temporary overlay needs none,
    /// because its file is deleted with the VM.
    pub(crate) fn writer(&self) -> DiskWriter {
        match &self.overlay {
            Some(overlay) if overlay.lifetime() == Lifetime::Kept => {
                DiskWriter(WrittenTo::Overlay(Arc::clone(overlay)))
            }
            Some(_) => DiskWriter(WrittenTo::Nothing),
            None => DiskWriter::of_image(&self.image),
        }
    }

    /// Returns the writer that waits until the persistent layers are durable.
    pub(crate) fn layer_writer(&self) -> DiskWriter {
        let below = self.overlay().and_then(OverlayFile::below);
        DiskWriter(below.map_or(WrittenTo::Nothing, |below| WrittenTo::Layers(below.clone())))
    }

    /// Returns the copy for a snapshot. The device must be at rest.
    ///
    /// # Errors
    ///
    /// Fails if the disk has no overlay, so that the changes are unknown, or if there are too many
    /// layers.
    pub(crate) fn copy(&self, basis: SnapshotBasis) -> Result<DiskCopy, DiskError> {
        let overlay = self.overlay().ok_or(DiskError::NotShareable)?;
        overlay.copy(self.layer_files(), self.listed_layer_count, basis)
    }

    /// Describes the overlay for its copy on another host. The device can run.
    ///
    /// # Errors
    ///
    /// Fails if the disk has no overlay, or if its state is not accessible.
    pub(crate) fn overlay_outline(&self) -> Result<OverlayOutline, DiskError> {
        let overlay = self.overlay().ok_or(DiskError::NotShareable)?;
        overlay.with_state(|overlay| overlay.outline(self.listed_layer_count))
    }

    /// Starts to copy the overlay to another host. The device can run.
    ///
    /// # Errors
    ///
    /// Fails if the disk has no overlay, if its state is not accessible, or if the storage has lost
    /// data.
    pub(crate) fn begin_transfer(&self) -> Result<DiskTransfer, DiskError> {
        let overlay = self.overlay().ok_or(DiskError::NotShareable)?;
        overlay.begin_transfer(self.layer_files(), self.listed_layer_count)
    }

    /// Returns the files of the layers. A copy never includes the content of a layer in the spec,
    /// and all others are complete.
    fn layer_files(&self) -> Vec<Arc<File>> {
        let layers = self.layers.iter().map(|layer| Arc::clone(&layer.file));
        layers.collect()
    }

    /// Continues the change tracking from `changes`, or stops it. Returns the changes until now.
    pub(crate) fn replace_changes(&self, changes: Option<ChangesSince>) -> Option<ChangesSince> {
        let overlay = self.overlay()?;
        let until_now = overlay.changes();
        overlay.set_changes(changes);
        until_now
    }

    /// Starts the change tracking for a restored disk.
    pub fn count_changes_since_restore(&self) {
        if let Some(overlay) = self.overlay() {
            overlay.count_changes_since_restore(self.listed_layer_count);
        }
    }

    /// Returns the format that the content of a raw image suggests, for a warning. The guest of a
    /// raw disk can write any content, so the result must not affect the interpretation of the
    /// image.
    #[must_use]
    pub fn format_suggested_by_content(&self) -> Option<ImageFormat> {
        match self.formatted {
            Some(_) => None,
            None => ImageFormat::suggested_by(self.image.file()),
        }
    }

    /// Returns the access of the guest.
    #[must_use]
    pub fn access(&self) -> ImageAccess {
        match self.overlay {
            Some(_) => ImageAccess::ReadWrite,
            None => self.image.access(),
        }
    }

    /// Returns the number of 512-byte sectors.
    #[must_use]
    pub fn sector_count(&self) -> u64 {
        let base = || self.base_sector_count.load(Ordering::Relaxed);
        self.overlay().map_or_else(base, OverlayFile::sector_count)
    }

    /// Returns the size.
    #[must_use]
    pub fn size(&self) -> ByteSize {
        // The size was a number of bytes before the division.
        ByteSize::from_bytes(self.sector_count().saturating_mul(SECTOR_SIZE))
    }

    /// Changes the size. A disk with an overlay can only grow, and its base stays unchanged.
    ///
    /// Without an overlay, Kiln extends a file that is too small, if the guest may write to it. It
    /// never truncates a file, because this would destroy data, and it cannot change a block
    /// device. In both cases, the operator must do so first.
    ///
    /// # Errors
    ///
    /// Fails if the overlay does not support the new size, or if the file or block device does not
    /// have it.
    pub(crate) fn resize(&self, size: ByteSize) -> Result<(), DiskError> {
        let sector_count = whole_sectors(size)?;
        if let Some(overlay) = self.overlay() {
            return Ok(overlay.grow(sector_count)?);
        }
        self.image.check_blocks(size)?;
        let mut actual = match &self.formatted {
            Some(_) => self.size(),
            None => self.image.size()?,
        };
        let is_growable =
            self.image.place() == ImagePlace::File && self.image.access() == ImageAccess::ReadWrite;
        if actual < size && is_growable {
            let grown = self.image.file().set_len(size.as_u64());
            grown.map_err(DiskError::Grow)?;
            actual = size;
        }
        if actual.as_u64() / SECTOR_SIZE != sector_count {
            return Err(DiskError::OtherSize {
                place: self.image.place(),
                actual,
                wanted: size,
            });
        }
        self.base_sector_count
            .store(sector_count, Ordering::Relaxed);
        Ok(())
    }

    /// Returns the ID of the disk.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// Returns the number of sectors of a disk with this size, which must be a multiple of the sector
/// size.
fn whole_sectors(size: ByteSize) -> Result<u64, DiskError> {
    let is_whole = size.is_multiple_of(ByteSize::from_bytes(SECTOR_SIZE));
    if size == ByteSize::ZERO || !is_whole {
        return Err(DiskError::NotWholeSectors(size));
    }
    Ok(size.as_u64() / SECTOR_SIZE)
}
