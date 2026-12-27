//! The content of a disk: a file or block device, optionally with an overlay for the writes.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use kiln_image::{Image, ImageAccess, ImageError, ImagePlace, WhenInUse};
use kiln_image_formats::ImageFormat;
use kiln_overlay::{ChangesSince, Layers, OverlayError, SnapshotBasis, WhenNew};
use kiln_served_image::{ServedImage, ServerSettings, StopRequest};
use kiln_units::ByteSize;

use crate::disk_error::DiskError;
use crate::disk_writer::{DiskWriter, WrittenTo};
use crate::formatted_image::FormattedImage;
use crate::layer_files::{check_passed_layer, open_layers};
use crate::memory_files::is_in_memory;
use crate::overlay_file::{Lifetime, NewOverlay, OverlayFile, PassedOverlay};
use crate::saving::DiskCopy;
use crate::settling::Settling;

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
    /// The frozen layers between the base and the overlay, the lowest first. They are locked while
    /// they are open.
    layers: Vec<Arc<File>>,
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
    /// Opens a disk. Its serial number consists of the first 20 bytes of `id`.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be opened or is not a disk, or if another VM uses it and at least
    /// one of the two writes to it.
    pub fn open(path: &Path, access: ImageAccess, id: &str) -> Result<Self, ImageError> {
        Self::from_image(Image::open(path, access)?, id)
    }

    /// Returns the disk in a passed file, for a process that cannot open it. The file has the
    /// restrictions of [`Image::from_file`].
    ///
    /// # Errors
    ///
    /// Fails if the file is not a disk, if its access mode does not allow `access`, or if another
    /// VM uses it and at least one of the two writes to it.
    pub fn from_file(
        file: File,
        access: ImageAccess,
        id: &str,
        when_in_use: WhenInUse,
    ) -> Result<Self, ImageError> {
        Self::from_image(Image::from_file(file, access, when_in_use)?, id)
    }

    /// Returns the disk in an image that is not raw. The guest can write to the disk only with an
    /// overlay. `referenced` contains the files that the image may refer to, for example its backing
    /// files.
    ///
    /// # Errors
    ///
    /// Fails if a referenced file cannot be opened, if another VM writes to it, or if the image
    /// cannot be used: see [`FormatError`](kiln_image_formats::FormatError).
    pub fn from_formatted_image(
        image: Image,
        format: ImageFormat,
        referenced: &[PathBuf],
        id: &str,
    ) -> Result<Self, DiskError> {
        let formatted = FormattedImage::read(&image, format, referenced)?;
        let sector_count = formatted.map().sector_count();
        Ok(Self {
            formatted: Some(Arc::new(formatted)),
            ..Self::with_sectors(image, sector_count, id)?
        })
    }

    /// Returns the disk whose image a disk server fetches on demand. The guest can write to the
    /// disk only with an overlay. [`Self::start_fetching`] must be called before the first read.
    ///
    /// # Errors
    ///
    /// Fails if the server does not provide the image, or if its file cannot be used.
    pub fn from_server(settings: ServerSettings, id: &str) -> Result<Self, DiskError> {
        let (server, image) = ServedImage::connect(settings)?;
        Ok(Self {
            server: Some(Arc::new(server)),
            ..Self::from_image(image, id)?
        })
    }

    /// Starts the thread that maintains the connection to the disk server, if there is one.
    /// `stop_vm` is called if a read exceeds the timeout, and the settings of the server require a
    /// stop of the VM.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub fn start_fetching(&self, stop_vm: StopRequest) -> Result<(), DiskError> {
        match &self.server {
            Some(server) => server.start(stop_vm).map_err(DiskError::ServerThread),
            None => Ok(()),
        }
    }

    /// Returns the disk in a raw image.
    ///
    /// # Errors
    ///
    /// Fails if the image does not contain a sector.
    pub fn from_image(image: Image, id: &str) -> Result<Self, ImageError> {
        let base_sector_count = image.size()?.as_u64() / SECTOR_SIZE;
        Self::with_sectors(image, base_sector_count, id)
    }

    /// Returns the disk with this number of sectors in an image.
    fn with_sectors(image: Image, base_sector_count: u64, id: &str) -> Result<Self, ImageError> {
        if base_sector_count == 0 {
            return Err(ImageError::Empty);
        }
        Ok(Self {
            image,
            formatted: None,
            server: None,
            overlay: None,
            layers: Vec::new(),
            listed_layer_count: 0,
            base_sector_count: AtomicU64::new(base_sector_count),
            min_sector_count: base_sector_count,
            id: id.to_owned(),
            is_shared: AtomicBool::new(false),
            has_passed_overlay_on: AtomicBool::new(false),
        })
    }

    /// Sets the minimum size of the disk with an overlay, which is added afterwards. The sectors
    /// beyond the end of the base initially contain zeros. The disk is larger if its overlay or its
    /// layers are.
    ///
    /// # Errors
    ///
    /// Fails if the size is not a multiple of the sector size, or if the base is larger.
    pub fn with_min_size(self, size: ByteSize) -> Result<Self, DiskError> {
        let min_sector_count = whole_sectors(size)?;
        if min_sector_count < self.min_sector_count {
            return Err(DiskError::LargerImage {
                place: self.image.place(),
                actual: self.size(),
                wanted: size,
            });
        }
        Ok(Self {
            min_sector_count,
            ..self
        })
    }

    /// Adds an overlay, so that the guest can write to the disk without a change to its base. The
    /// overlay at `overlay` belongs to this disk alone. `layers` are the frozen overlays between
    /// the two, the lowest first.
    ///
    /// # Errors
    ///
    /// Fails if a file cannot be used, or if the layers do not match.
    pub fn with_overlay(
        self,
        overlay: &Path,
        layers: &[PathBuf],
        when_new: WhenNew,
    ) -> Result<Self, DiskError> {
        let files = open_layers(layers)?;
        let layers = self.read_layers(&files)?;
        let overlay = OverlayFile::open(overlay, self.min_sector_count, layers, when_new)?;
        Ok(Self {
            overlay: Some(Arc::new(overlay)),
            listed_layer_count: files.len(),
            layers: files,
            ..self
        })
    }

    /// Adds an empty overlay for a guest whose snapshot contains all its writes, in `layers`. The
    /// overlay is created if it does not exist. It must be empty, because the restored guest would
    /// not know its content.
    ///
    /// # Errors
    ///
    /// Fails if the overlay is not empty, if a file cannot be used, or if the layers do not match.
    pub fn with_unwritten_overlay(
        self,
        overlay: &Path,
        layers: &[PathBuf],
    ) -> Result<Self, DiskError> {
        match self.with_overlay(overlay, layers, WhenNew::Create) {
            Ok(disk) if disk.overlay().is_none_or(OverlayFile::is_empty) => Ok(disk),
            // This may be the overlay of the saved VM.
            Ok(_) | Err(DiskError::Overlay(OverlayError::OtherLayers | OverlayError::Frozen)) => {
                Err(DiskError::OverlayNotNew)
            }
            Err(error) => Err(error),
        }
    }

    /// Adds an overlay in a new file, such as a temporary one. `saved` are the layers of a
    /// snapshot, above the other layers.
    ///
    /// # Errors
    ///
    /// Fails if a layer cannot be used, or if the layers do not match.
    pub fn with_new_overlay(
        self,
        overlay: NewOverlay,
        layers: &[PathBuf],
        saved: &[PathBuf],
    ) -> Result<Self, DiskError> {
        let mut files = open_layers(layers)?;
        files.extend(open_layers(saved)?);
        let layers = self.read_layers(&files)?;
        let overlay = OverlayFile::new(overlay, self.min_sector_count, layers, None)?;
        Ok(Self {
            overlay: Some(Arc::new(overlay)),
            listed_layer_count: files.len().saturating_sub(saved.len()),
            layers: files,
            ..self
        })
    }

    /// Adds an overlay that another process has opened. Unlike a [`NewOverlay`], the overlay can
    /// contain earlier writes to this disk, but only without layers in between.
    ///
    /// # Errors
    ///
    /// Fails if another VM uses the overlay, or if it does not match the disk.
    pub fn with_passed_overlay(self, overlay: PassedOverlay) -> Result<Self, DiskError> {
        let layers = self.read_layers(&[])?;
        let overlay = OverlayFile::from_passed(overlay, self.min_sector_count, layers)?;
        Ok(Self {
            overlay: Some(Arc::new(overlay)),
            ..self
        })
    }

    /// Reads the layers above the base from their files.
    fn read_layers(&self, files: &[Arc<File>]) -> Result<Layers, OverlayError> {
        let base_sector_count = self.base_sector_count.load(Ordering::Relaxed);
        Layers::open(files.iter().map(Arc::as_ref), base_sector_count)
    }

    /// Returns a disk with the same content, for a process that is about to be forked. The files
    /// stay locked until both processes and their rings have closed them. If this disk has an
    /// overlay, the overlay must be empty, and the new disk requires one too: see [`Self::on_top`].
    ///
    /// # Errors
    ///
    /// Fails if the guest writes to the base, because two writers would destroy its content, or if
    /// this process has too many open files.
    pub(crate) fn share(&self, overlay: Option<NewOverlay>) -> Result<Self, DiskError> {
        let overlay = match (&self.overlay, overlay) {
            (Some(own), Some(new)) => {
                own.check_on_top(&new)?;
                let below = own.below().cloned();
                let layers = own.layers()?;
                Some(OverlayFile::new(new, self.sector_count(), layers, below)?)
            }
            (None, None) if self.image.access() == ImageAccess::ReadOnly => None,
            _ => return Err(DiskError::NotShareable),
        };
        let shared = self.with_layers(
            self.layers.clone(),
            self.listed_layer_count,
            overlay.map(Arc::new),
        )?;
        Ok(Self {
            // The other process needs a connection of its own.
            server: self.server.as_ref().map(|server| Arc::new(server.share())),
            ..shared
        })
    }

    /// Returns a disk with the same content and a new overlay. The current overlay becomes its
    /// highest layer, and must be frozen before any use of the new one. `below` reports when that
    /// layer is durable. Returns nothing if the current overlay is empty, because other VMs can
    /// then use the layers unchanged.
    ///
    /// # Errors
    ///
    /// Fails if there is no overlay, if there are too many layers, or if a system call fails.
    pub(crate) fn on_top(
        &self,
        new: NewOverlay,
        below: Option<Settling>,
    ) -> Result<Option<Self>, DiskError> {
        let own = self.overlay().ok_or(DiskError::NotShareable)?;
        own.check_on_top(&new)?;
        let Some((layers, file)) = own.as_layer()? else {
            return Ok(None);
        };
        let overlay = OverlayFile::new(new, self.sector_count(), layers, below)?;
        // The changes since the last snapshot stay the same, although they are in another layer
        // now.
        overlay.set_changes(own.changes());
        let mut files = self.layers.clone();
        files.push(file);
        let listed_layer_count = match own.lifetime() {
            Lifetime::Kept => files.len(),
            Lifetime::Temporary => self.listed_layer_count,
        };
        self.with_layers(files, listed_layer_count, Some(Arc::new(overlay)))
            .map(Some)
    }

    /// Returns the same disk with the lowest `count` layers replaced by a merged layer, and the
    /// layers for its overlay. The caller must then either pass both to
    /// [`Self::hand_overlay_to`], or drop them.
    ///
    /// # Errors
    ///
    /// Fails if there is no overlay, if the spec does not have this number of layers, or if the file does not contain
    /// exactly these layers.
    pub(crate) fn with_merged_layer(
        &self,
        count: usize,
        merged: File,
    ) -> Result<(Self, Layers), DiskError> {
        if count == 0 || count > self.listed_layer_count {
            return Err(DiskError::MergedLayerCount {
                listed: self.listed_layer_count,
                count,
            });
        }
        let overlay = self.overlay.as_ref().ok_or(DiskError::NotShareable)?;
        check_passed_layer(&merged)?;
        let layers = overlay.layers_with_merged(count, &merged)?;
        let mut files = vec![Arc::new(merged)];
        files.extend(self.layers.iter().skip(count).cloned());
        let listed_layer_count = self
            .listed_layer_count
            .saturating_sub(count)
            .saturating_add(1);
        let disk = self.with_layers(files, listed_layer_count, Some(Arc::clone(overlay)))?;
        // Until the overlay is handed over, the current disk is responsible for its lock.
        disk.has_passed_overlay_on.store(true, Ordering::Relaxed);
        Ok((disk, layers))
    }

    /// Makes a disk of [`Self::with_merged_layer`] the user of the overlay.
    ///
    /// # Errors
    ///
    /// Fails without an effect if a driver uses the disk.
    pub(crate) fn hand_overlay_to(&self, next: &Self, layers: Layers) -> Result<(), DiskError> {
        let overlay = self.overlay().ok_or(DiskError::NotShareable)?;
        overlay.replace_layers(layers)?;
        next.has_passed_overlay_on.store(false, Ordering::Relaxed);
        self.has_passed_overlay_on.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Returns the same disk with other overlays, for this or another process. Both use the same
    /// connection to a disk server.
    fn with_layers(
        &self,
        layers: Vec<Arc<File>>,
        listed_layer_count: usize,
        overlay: Option<Arc<OverlayFile>>,
    ) -> Result<Self, DiskError> {
        self.is_shared.store(true, Ordering::Relaxed);
        Ok(Self {
            image: self.image.share()?,
            formatted: self.formatted.clone(),
            server: self.server.clone(),
            overlay,
            layers,
            listed_layer_count,
            base_sector_count: AtomicU64::new(self.base_sector_count.load(Ordering::Relaxed)),
            min_sector_count: self.min_sector_count,
            id: self.id.clone(),
            is_shared: AtomicBool::new(true),
            has_passed_overlay_on: AtomicBool::new(false),
        })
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
        self.image.unlock()
    }

    /// Locks the files again after [`Self::unlock`], without a wait. Fails if another VM uses one of
    /// them.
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

    /// Returns all open files of the disk.
    pub fn files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        let overlay = self.overlay.iter().map(|overlay| overlay.readable());
        let below = self.overlay.iter().filter_map(|overlay| overlay.below());
        let below = below.map(AsFd::as_fd);
        let synced = self
            .image
            .synced_file()
            .into_iter()
            .map(|file| file.as_fd());
        self.served_files()
            .chain(synced)
            .chain(overlay)
            .chain(below)
    }

    /// Returns the files for requests: the base, the overlay if there is one, the layers, and the
    /// files that the image refers to.
    pub(crate) fn served_files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        let overlay = self.overlay.iter().map(|overlay| overlay.as_fd());
        let layers = self.layers.iter().map(|layer| layer.as_fd());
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

    /// Returns whether the worker has to decode parts of the image, which takes long.
    pub(crate) fn has_encoded_parts(&self) -> bool {
        let formatted = self.formatted.as_ref();
        formatted.is_some_and(|formatted| formatted.map().has_blocks())
    }

    /// Returns whether the guest writes to a file whose content is not in the memory of the host.
    pub(crate) fn has_storage_for_writes(&self) -> bool {
        let written = match (&self.overlay, self.image.access()) {
            (Some(overlay), _) => overlay.as_fd(),
            (None, ImageAccess::ReadWrite) => self.image.file().as_fd(),
            (None, ImageAccess::ReadOnly) => return false,
        };
        !is_in_memory(written)
    }

    /// Returns the disk server, if there is one.
    pub(crate) fn server(&self) -> Option<&Arc<ServedImage>> {
        self.server.as_ref()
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

    /// Returns the copy for a snapshot. The device must be at rest.
    ///
    /// # Errors
    ///
    /// Fails if the disk has no overlay, so that the changes are unknown, or if there are too many
    /// layers.
    pub(crate) fn copy(&self, basis: SnapshotBasis) -> Result<DiskCopy, DiskError> {
        let overlay = self.overlay().ok_or(DiskError::NotShareable)?;
        overlay.copy(self.layers.clone(), self.listed_layer_count, basis)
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

    /// Returns the format that the content of a raw image suggests, for a warning. The guest of a raw
    /// disk can write any content, so the result must not affect the interpretation of the image.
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
