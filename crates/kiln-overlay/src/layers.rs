//! Layers: the frozen overlays below the overlay of a guest.
//!
//! A fork freezes the overlay of a VM, which then becomes a layer. The VM and its children share
//! the layer, and each has a new overlay on top. Forking a child adds another layer.
//!
//! If a layer were missing or in the wrong position, the disk would contain a mixture of old and
//! new sectors. Each overlay therefore stores the ID of the contents below it, and a stack with
//! inconsistent IDs is rejected. An ID identifies the disk contents, and not the file. A merged
//! layer has the ID of its highest original layer.

use std::fs::File;
use std::io;
use std::ops::Range;
use std::sync::Arc;

use zerocopy::IntoBytes;

use crate::OverlayError;
use crate::header::{Identity, State};
use crate::layout::{Layout, SECTOR_SIZE};
use crate::overlay::{Place, Run, read_header, read_map};
use crate::sector_map::SectorMap;

/// The maximum number of layers of a disk. A read of an unwritten sector has to search all layers.
pub const MAX_LAYERS: usize = 16;

/// The ID of the contents of a disk: a random number, or 0 for the base.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ContentId(pub(crate) [u8; 16]);

impl ContentId {
    /// The ID of an unmodified disk.
    pub(crate) const BASE: Self = Self([0; 16]);

    /// Returns a new random ID.
    pub(crate) fn random() -> io::Result<Self> {
        let mut id = [0; 16];
        fill_with_random(&mut id)?;
        Ok(Self(id))
    }
}

/// Fills a buffer with random bytes. The system call works without opening a file, which a confined
/// thread cannot do.
#[cfg(target_os = "linux")]
fn fill_with_random(bytes: &mut [u8]) -> io::Result<()> {
    // The kernel never returns fewer bytes for a request of up to 256 bytes.
    rustix::rand::getrandom(bytes, rustix::rand::GetRandomFlags::empty())?;
    Ok(())
}

/// Fills a buffer with random bytes.
#[cfg(not(target_os = "linux"))]
fn fill_with_random(bytes: &mut [u8]) -> io::Result<()> {
    io::Read::read_exact(&mut File::open("/dev/urandom")?, bytes)
}

/// A frozen overlay.
#[derive(Debug)]
pub(crate) struct Layer {
    /// The ID of the disk contents including this layer.
    pub(crate) id: ContentId,
    /// The layout of the file. The disk may have been smaller when the layer was frozen.
    pub(crate) layout: Layout,
    /// The sectors in the layer.
    pub(crate) map: SectorMap,
}

/// The layers of a disk, or a consecutive part of them. Clones and forked processes share the maps.
#[derive(Clone, Debug)]
pub struct Layers {
    /// The size of the base in sectors.
    base_sector_count: u64,
    /// The ID of the contents below the lowest layer.
    below: ContentId,
    /// The layers, from the lowest to the highest.
    list: Vec<Arc<Layer>>,
}

impl Layers {
    /// Returns an empty list, directly above a base of this size.
    #[must_use]
    pub const fn none(base_sector_count: u64) -> Self {
        Self::on_top_of(ContentId::BASE, base_sector_count)
    }

    /// Returns an empty list, above the contents with this ID, for a disk with a base of this size.
    pub(crate) const fn on_top_of(below: ContentId, base_sector_count: u64) -> Self {
        Self {
            base_sector_count,
            below,
            list: Vec::new(),
        }
    }

    /// Reads the layers above a base of this size from their files, from the lowest to the highest.
    ///
    /// # Errors
    ///
    /// Fails if a file cannot be read or is not a layer, if a layer belongs to a base of another
    /// size, or if the IDs are inconsistent.
    pub fn open<'file>(
        files: impl IntoIterator<Item = &'file File>,
        base_sector_count: u64,
    ) -> Result<Self, OverlayError> {
        Self::none(base_sector_count).with(files)
    }

    /// Reads consecutive layers of a disk, which may be above other layers.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::open`], or if there are no files.
    pub fn open_part(files: &[Arc<File>]) -> Result<Self, OverlayError> {
        let lowest = files.first().ok_or(OverlayError::NoLayers)?;
        let (_, lowest) = read_header(lowest)?.check()?;
        let below = Self::on_top_of(lowest.below, lowest.base_sector_count);
        below.with(files.iter().map(Arc::as_ref))
    }

    /// Returns the same layers with the lowest `count` ones replaced by a merged layer.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read or is not a layer, or if it does not contain exactly these
    /// layers.
    pub fn with_lowest_merged(&self, count: usize, merged: &File) -> Result<Self, OverlayError> {
        let highest = count.checked_sub(1).and_then(|last| self.list.get(last));
        let highest = highest.ok_or(OverlayError::NoLayers)?;
        let layers = Self::on_top_of(self.below, self.base_sector_count).with([merged]);
        let mut layers = layers.map_err(|error| match error {
            OverlayError::OtherLayers => OverlayError::OtherMergedLayers,
            error => error,
        })?;
        if layers.id() != highest.id || layers.sector_count() != highest.layout.sector_count() {
            return Err(OverlayError::OtherMergedLayers);
        }
        layers.list.extend(self.list.iter().skip(count).cloned());
        Ok(layers)
    }

    /// Returns the layers above the lowest `count` ones.
    #[must_use]
    pub fn above_lowest(&self, count: usize) -> Self {
        Self {
            base_sector_count: self.base_sector_count,
            below: self.id_of_lowest(count),
            list: self.list.iter().skip(count).cloned().collect(),
        }
    }

    /// Reads further layers, and adds them on top.
    fn with<'file>(
        self,
        files: impl IntoIterator<Item = &'file File>,
    ) -> Result<Self, OverlayError> {
        let mut layers = self;
        for file in files {
            let header = read_header(file)?;
            let (layout, identity) = header.check()?;
            layers.check_base(&identity)?;
            match header.state()? {
                State::Frozen => {}
                State::Freezing => return Err(OverlayError::Freezing),
                State::Writable => return Err(OverlayError::NotFrozen),
                State::Incomplete => return Err(OverlayError::Incomplete),
            }
            layers.check_below(&layout, &identity)?;
            layers.push(Layer {
                id: identity.id,
                layout,
                map: read_map(file, &layout)?,
            })?;
        }
        Ok(layers)
    }

    /// Returns whether an overlay is being frozen, that is, becomes a layer as soon as it is
    /// durable.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read or is not an overlay.
    pub fn is_freezing(file: &File) -> Result<bool, OverlayError> {
        let header = read_header(file)?;
        header.check()?;
        Ok(header.state()? == State::Freezing)
    }

    /// Returns the size of the header and the map at the start of a layer, in bytes. If the file
    /// does not contain the rest of the layer yet, the rest must be a hole for [`Self::open`]. This
    /// function reads only the first [`HEADER_SIZE`](crate::HEADER_SIZE) bytes.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read or is not an overlay.
    pub fn metadata_size(file: &File) -> Result<u64, OverlayError> {
        let (layout, _) = read_header(file)?.check()?;
        Ok(layout.map_end())
    }

    /// Completes an interrupted freeze, after a crash of the host or of the responsible process.
    /// The layer contains at least the last durable state. No process may use the overlay, or an
    /// overlay on top of it. The latter contains no durable data, because its commits wait for the
    /// freeze. Files that are not being frozen remain unchanged.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read or written, or is not an overlay.
    pub fn end_interrupted_freeze(file: &File) -> Result<(), OverlayError> {
        let mut header = read_header(file)?;
        header.check()?;
        if header.state()? == State::Freezing {
            header.set_state(State::Frozen);
            // The map may not be durable yet either.
            file.sync_all()?;
            kiln_direct_io::write_all_at(file, header.as_bytes(), 0)?;
            file.sync_all()?;
        }
        Ok(())
    }

    /// Returns the size of the disk including all layers, in sectors. A layer is never smaller than
    /// what is below it.
    #[must_use]
    pub fn sector_count(&self) -> u64 {
        let highest = self.list.last();
        highest.map_or(self.base_sector_count, |layer| layer.layout.sector_count())
    }

    /// Returns the size of the base, in sectors.
    pub(crate) const fn base_sector_count(&self) -> u64 {
        self.base_sector_count
    }

    /// Returns the location of the first sector, and the number of consecutive sectors there.
    #[must_use]
    pub fn run(&self, sectors: Range<u64>) -> Run {
        let maps = self.maps().enumerate().rev();
        let mut end = sectors.end;
        for (number, map) in maps {
            let stretch = map.stretch(sectors.start..end);
            end = stretch.end;
            if stretch.is_present {
                let place = Place::Layer(number);
                return Run { place, end };
            }
        }
        if sectors.start < self.base_sector_count {
            let end = end.min(self.base_sector_count);
            let place = Place::Base;
            return Run { place, end };
        }
        let place = Place::BeyondBase;
        Run { place, end }
    }

    /// Returns the position of the data of a sector in the file of its location, unless no file
    /// contains the sector. The files of the layers can store a sector at different positions.
    /// Within one file, consecutive sectors have consecutive positions.
    #[must_use]
    pub fn data_position(&self, place: Place, sector: u64) -> Option<u64> {
        match place {
            Place::Base => Some(sector.saturating_mul(SECTOR_SIZE)),
            Place::Layer(number) => {
                let layer = self.list.get(number)?;
                Some(layer.layout.data_position(sector))
            }
            Place::BeyondBase | Place::Overlay => None,
        }
    }

    /// Returns the number of layers.
    #[must_use]
    pub fn count(&self) -> usize {
        self.list.len()
    }

    /// Adds a layer on top.
    pub(crate) fn push(&mut self, layer: Layer) -> Result<(), OverlayError> {
        if self.count() >= MAX_LAYERS {
            return Err(OverlayError::TooManyLayers);
        }
        self.list.push(Arc::new(layer));
        Ok(())
    }

    /// Returns the ID of the disk contents including all layers.
    pub(crate) fn id(&self) -> ContentId {
        self.id_of_lowest(self.count())
    }

    /// Returns the ID of the disk contents including only the lowest `count` layers.
    pub(crate) fn id_of_lowest(&self, count: usize) -> ContentId {
        let highest = self.list.iter().take(count).next_back();
        highest.map_or(self.below, |layer| layer.id)
    }

    /// Returns the ID of the contents below all layers.
    pub(crate) const fn below(&self) -> ContentId {
        self.below
    }

    /// Returns the maps of the layers, from the lowest to the highest.
    pub(crate) fn maps(&self) -> impl DoubleEndedIterator<Item = &SectorMap> + ExactSizeIterator {
        self.list.iter().map(|layer| &layer.map)
    }

    /// Checks that an overlay was created for a disk with a base of the same size.
    pub(crate) fn check_base(&self, identity: &Identity) -> Result<(), OverlayError> {
        if identity.base_sector_count == self.base_sector_count {
            return Ok(());
        }
        Err(OverlayError::OtherDisk {
            overlay: identity.base_sector_count,
            disk: self.base_sector_count,
        })
    }

    /// Checks that an overlay was created on top of these layers.
    pub(crate) fn check_below(
        &self,
        layout: &Layout,
        identity: &Identity,
    ) -> Result<(), OverlayError> {
        if identity.below != self.id() {
            return Err(OverlayError::OtherLayers);
        }
        if layout.sector_count() < self.sector_count() {
            return Err(OverlayError::Damaged {
                problem: "it is smaller than the layers below it",
            });
        }
        Ok(())
    }
}
