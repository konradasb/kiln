//! The overlay of a disk and the layers below it, and the disks that share them after a fork, a
//! snapshot or a merge.

use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use kiln_image::{Alignment, AlignmentError, ImageAccess, ImageError, PageCache};
use kiln_overlay::{ContentId, Layers, OverlayError, OverlayOutline, WhenNew};
use kiln_served_image::ServedImage;

use super::Disk;
use crate::disk_error::DiskError;
use crate::layer_files::{
    LayerFile, OpenLayer, check_passed_layer, open_complete_layers, open_layers, read_layers,
};
use crate::overlay_file::{Lifetime, NewOverlay, OverlayFile, PassedOverlay};
use crate::received_overlay::ReceivedOverlayFile;
use crate::settling::Settling;

impl Disk {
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
        layers: &[LayerFile],
        when_new: WhenNew,
    ) -> Result<Self, DiskError> {
        self.with_overlay_on(overlay, layers, when_new, |_| Ok(()))
    }

    /// Adds an overlay like [`Self::with_overlay`]. `check` receives the ID of the contents of the
    /// layers, before a file is created.
    fn with_overlay_on(
        self,
        overlay: &Path,
        layers: &[LayerFile],
        when_new: WhenNew,
        check: impl FnOnce(ContentId) -> Result<(), DiskError>,
    ) -> Result<Self, DiskError> {
        let page_cache = self.image.page_cache();
        let files = open_layers(layers, page_cache)?;
        let layers = read_layers(self.no_layers(), layers, &files)?;
        check(layers.id())?;
        let min_sector_count = self.min_sector_count;
        let overlay = OverlayFile::open(overlay, page_cache, min_sector_count, layers, when_new)?;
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
    /// `check` receives the ID of the contents of the layers. If it fails, no file is created.
    ///
    /// # Errors
    ///
    /// Fails if the overlay is not empty, if a file cannot be used, or if the layers do not match.
    pub fn with_unwritten_overlay(
        self,
        overlay: &Path,
        layers: &[LayerFile],
        check: impl FnOnce(ContentId) -> Result<(), DiskError>,
    ) -> Result<Self, DiskError> {
        match self.with_overlay_on(overlay, layers, WhenNew::Create, check) {
            Ok(disk) if disk.overlay().is_none_or(OverlayFile::is_empty) => Ok(disk),
            // This may be the overlay of the saved VM.
            Ok(_) | Err(DiskError::Overlay(OverlayError::OtherLayers | OverlayError::Frozen)) => {
                Err(DiskError::OverlayNotNew)
            }
            Err(error) => Err(error),
        }
    }

    /// Adds an overlay in a new file, such as a temporary one. `saved` are the layers of a
    /// snapshot, above the other layers. They must be complete files, because the next snapshot
    /// copies them.
    ///
    /// # Errors
    ///
    /// Fails if a layer cannot be used, or if the layers do not match.
    pub fn with_new_overlay(
        self,
        overlay: NewOverlay,
        layers: &[LayerFile],
        saved: &[LayerFile],
    ) -> Result<Self, DiskError> {
        let page_cache = self.image.page_cache();
        let mut files = open_layers(layers, page_cache)?;
        files.extend(open_complete_layers(saved, page_cache)?);
        let layers = read_layers(self.no_layers(), layers.iter().chain(saved), &files)?;
        let overlay = OverlayFile::new(overlay, self.min_sector_count, layers, None)?;
        self.check_page_cache(overlay.alignment())?;
        Ok(Self {
            overlay: Some(Arc::new(overlay)),
            listed_layer_count: files.len().saturating_sub(saved.len()),
            layers: files,
            ..self
        })
    }

    /// Returns the ID of the disk contents including all layers, for a disk with a new overlay.
    /// Each layer identifies the contents below it, so this ID identifies all of them.
    ///
    /// # Errors
    ///
    /// Fails if the disk has no overlay, or if the overlay is not empty.
    pub fn contents_of_layers(&self) -> Result<ContentId, DiskError> {
        let overlay = self.overlay().ok_or(DiskError::NotShareable)?;
        Ok(overlay.layers()?.id())
    }

    /// Creates the file of the overlay that a migration copies to this disk. `outline` describes
    /// the overlay on the other host, and `layers` are the layers on this one. The disk itself
    /// stays without an overlay, because the VM opens the complete file later.
    ///
    /// # Errors
    ///
    /// Fails if the file exists or cannot be created, if a layer cannot be used, or if the base or
    /// the layers differ from those on the other host.
    pub fn receive_overlay(
        &self,
        overlay: &Path,
        layers: &[LayerFile],
        outline: &OverlayOutline,
    ) -> Result<ReceivedOverlayFile, DiskError> {
        let files = open_layers(layers, self.image.page_cache())?;
        let layers = read_layers(self.no_layers(), layers, &files)?;
        ReceivedOverlayFile::create(overlay, outline, layers)
    }

    /// Adds an overlay that another process has opened. Unlike a [`NewOverlay`], the overlay can
    /// contain earlier writes to this disk, but only without layers in between.
    ///
    /// # Errors
    ///
    /// Fails if another VM uses the overlay, or if it does not match the disk.
    pub fn with_passed_overlay(self, overlay: PassedOverlay) -> Result<Self, DiskError> {
        let overlay = OverlayFile::from_passed(overlay, self.min_sector_count, self.no_layers())?;
        self.check_page_cache(overlay.alignment())?;
        Ok(Self {
            overlay: Some(Arc::new(overlay)),
            ..self
        })
    }

    /// Checks that a passed file bypasses the page cache of the host if this disk does. `alignment`
    /// is that of the file.
    fn check_page_cache(&self, alignment: Option<Alignment>) -> Result<(), DiskError> {
        match (self.image.page_cache(), alignment) {
            (PageCache::Bypassed, None) => Err(ImageError::from(AlignmentError::NotDirect).into()),
            _ => Ok(()),
        }
    }

    /// Returns the base without layers.
    fn no_layers(&self) -> Layers {
        Layers::none(self.base_sector_count.load(Ordering::Relaxed))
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
                let overlay = OverlayFile::new(new, self.sector_count(), layers, below)?;
                self.check_page_cache(overlay.alignment())?;
                Some(overlay)
            }
            (None, None) if self.image.access() == ImageAccess::ReadOnly => None,
            _ => return Err(DiskError::NotShareable),
        };
        // The other process needs connections of its own.
        let share = |server: &Option<Arc<ServedImage>>| {
            let server = server.as_ref();
            server.map(|server| Arc::new(server.share()))
        };
        let layers = self.layers.iter().map(|layer| OpenLayer {
            file: Arc::clone(&layer.file),
            server: share(&layer.server),
            alignment: layer.alignment,
        });
        let layers = layers.collect();
        let shared = self.with_layers(layers, self.listed_layer_count, overlay.map(Arc::new))?;
        Ok(Self {
            server: share(&self.server),
            ..shared
        })
    }

    /// Returns a disk with the same content and a new overlay. The current overlay becomes its
    /// highest layer, and must be frozen before any use of the new one. `below` reports when the
    /// highest persistent layer is durable. Returns nothing if the current overlay is empty,
    /// because other VMs can then use the layers unchanged.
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
        self.check_page_cache(overlay.alignment())?;
        // The changes since the last snapshot stay the same, although they are in another layer
        // now.
        overlay.set_changes(own.changes());
        let mut files = self.layers.clone();
        files.push(OpenLayer::new(file, own.alignment()));
        let listed_layer_count = match own.lifetime() {
            Lifetime::Kept => files.len(),
            Lifetime::Temporary => self.listed_layer_count,
        };
        self.with_layers(files, listed_layer_count, Some(Arc::new(overlay)))
            .map(Some)
    }

    /// Returns the number of layers in the spec, and the files of all other layers. The latter are
    /// above the former.
    pub(crate) fn unlisted_layer_files(&self) -> (usize, &[OpenLayer]) {
        let count = self.listed_layer_count;
        (count, self.layers.get(count..).unwrap_or_default())
    }

    /// Returns the same disk with the lowest `count` layers replaced by a merged layer, and the
    /// layers for its overlay. The caller must then either pass both to
    /// [`Self::hand_overlay_to`], or drop them. The spec then has to contain the merged layer,
    /// also if it did not contain all of the original ones.
    ///
    /// # Errors
    ///
    /// Fails if there is no overlay, if the disk does not have this number of layers, or if the
    /// file does not contain exactly these layers.
    pub(crate) fn with_merged_layer(
        &self,
        count: usize,
        merged: File,
    ) -> Result<(Self, Layers), DiskError> {
        if count == 0 || count > self.layers.len() {
            return Err(DiskError::MergedLayerCount {
                existing: self.layers.len(),
                count,
            });
        }
        let overlay = self.overlay.as_ref().ok_or(DiskError::NotShareable)?;
        check_passed_layer(&merged)?;
        let alignment = Alignment::of_passed(&merged);
        self.check_page_cache(alignment)?;
        let layers = overlay.layers_with_merged(count, &merged)?;
        let mut files = vec![OpenLayer::new(Arc::new(merged), alignment)];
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
    /// connections to disk servers.
    fn with_layers(
        &self,
        layers: Vec<OpenLayer>,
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
}
