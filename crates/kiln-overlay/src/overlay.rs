//! The interface of an overlay for the disk device.

pub(crate) mod located;
#[cfg(kani)]
mod proofs;
pub(crate) mod received;
pub(crate) mod saving;
pub(crate) mod size;
pub(crate) mod transfer;
pub(crate) mod uncopied;

use std::fs::File;
use std::io;
use std::ops::Range;
use std::sync::Arc;

use kiln_direct_io::AlignedBuffer;
use rustix::fs::{SeekFrom, seek};
use rustix::io::Errno;
use zerocopy::IntoBytes;

use crate::OverlayError;
use crate::commit::{CommitOutcome, Committer, Step, StepOutcome, SyncFailed};
use crate::header::{Header, Identity, State};
use crate::layers::{ContentId, Layer, Layers};
use crate::layout::Layout;
use crate::sector_map::{MapPage, SectorMap};
use saving::ChangesSince;
use size::OverlaySize;
use transfer::WriteLog;

/// The location of the data of a sector.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Place {
    /// The disk itself, because the sector was never written.
    Base,
    /// No file, because the sector was never written and is beyond the end of the disk itself. It
    /// contains zeros.
    BeyondBase,
    /// The layer with this index. The lowest layer has the index 0.
    Layer(usize),
    /// The overlay.
    Overlay,
}

/// Consecutive sectors in the same location.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Run {
    /// The location of the sectors.
    pub place: Place,
    /// The first sector after the run.
    pub end: u64,
}

/// The treatment of a file without an overlay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WhenNew {
    /// Create an empty overlay in the file.
    Create,
    /// Reject the file, because a restored guest relies on its previous writes.
    Refuse,
}

/// The storage of an overlay: a file, or a simulation in tests.
trait Storage {
    /// Writes whole pages of 4096 bytes at a position.
    fn write(&self, bytes: &[u8], position: u64) -> io::Result<()>;

    /// Makes all previous writes durable.
    fn sync(&self) -> io::Result<()>;
}

impl Storage for File {
    fn write(&self, bytes: &[u8], position: u64) -> io::Result<()> {
        // The disk can use direct I/O, which requires aligned memory.
        kiln_direct_io::write_all_at(self, bytes, position)
    }

    fn sync(&self) -> io::Result<()> {
        kiln_file_sync::sync_all(self)
    }
}

/// The state of an open overlay. The file itself belongs to the disk device, which transfers the
/// data.
#[derive(Debug)]
pub struct Overlay {
    /// The size of the disk, and the other contents of the header.
    size: OverlaySize,
    /// The layers between the overlay and the base.
    layers: Layers,
    /// The sectors in the overlay.
    map: SectorMap,
    /// The state of the commits.
    committer: Committer,
    /// The sectors written since the last snapshot, if they are tracked. A fork may have moved
    /// their data to a layer.
    changes: Option<Box<ChangesSince>>,
    /// The sectors written during a transfer of the disk to another host.
    write_log: WriteLog,
}

impl Overlay {
    /// Reads the overlay of a disk with these layers, or creates one in an empty file. A new
    /// overlay has a size of `new_sector_count`, or of the layers if they are larger. An existing
    /// one keeps its size. The caller must have exclusive access to the file.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read or written, or contains no suitable overlay.
    pub fn open(
        file: &File,
        new_sector_count: u64,
        layers: Layers,
        when_new: WhenNew,
    ) -> Result<Self, OverlayError> {
        let new_sector_count = new_sector_count.max(layers.sector_count());
        let new = Layout::growable(new_sector_count).ok_or(OverlayError::DiskTooLarge)?;
        let known = if file.metadata()?.len() == 0 {
            None
        } else {
            read(file, &new, &layers)?
        };
        let (size, map) = match (known, when_new) {
            (Some((size, map)), _) => {
                size.complete_length(file)?;
                (size, map)
            }
            (None, WhenNew::Create) => (create(file, new, &layers)?, SectorMap::default()),
            (None, WhenNew::Refuse) => return Err(OverlayError::Empty),
        };
        Ok(Self {
            map,
            ..Self::with_size(size, layers)
        })
    }

    /// Returns an empty overlay with this size.
    fn with_size(size: OverlaySize, layers: Layers) -> Self {
        Self {
            size,
            layers,
            map: SectorMap::default(),
            committer: Committer::default(),
            changes: None,
            write_log: WriteLog::default(),
        }
    }

    /// Returns the current state of the disk, which locates the data for a copy. Later changes of
    /// the overlay do not affect it.
    fn detached(&self) -> Self {
        // The disk can grow during the copy.
        let size = OverlaySize::new(self.size.layout(), *self.size.identity());
        Self {
            map: self.map.clone(),
            ..Self::with_size(size, self.layers.clone())
        }
    }

    /// Creates an overlay in an empty file, as the target of a merge of these layers. After the
    /// merge, the new layer can replace the original ones, also below existing overlays. Until
    /// [`Self::finish_freeze`], the file cannot be used as an overlay.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be written.
    pub fn for_merged(file: &File, layers: &Layers) -> Result<Self, OverlayError> {
        let layout = Layout::compact(layers.sector_count()).ok_or(OverlayError::DiskTooLarge)?;
        let identity = Identity {
            base_sector_count: layers.base_sector_count(),
            id: layers.id(),
            below: layers.below(),
        };
        let merged = Self::with_size(
            OverlaySize::new(layout, identity),
            Layers::on_top_of(layers.below(), layers.base_sector_count()),
        );
        file.set_len(layout.file_size())?;
        merged.size.write_header(file, State::Incomplete)?;
        Ok(merged)
    }

    /// Returns the location of the first sector, and the number of consecutive sectors there.
    #[must_use]
    pub fn run(&self, sectors: Range<u64>) -> Run {
        let own = self.map.stretch(sectors.clone());
        if own.is_present {
            return Run {
                place: Place::Overlay,
                end: own.end,
            };
        }
        self.layers.run(sectors.start..own.end)
    }

    /// Returns the first consecutive sectors in the range that the overlay itself contains. This
    /// method does not search the layers, whose content can alternate with each sector.
    #[must_use]
    pub fn next_own(&self, sectors: Range<u64>) -> Option<Range<u64>> {
        let first = self.map.stretch(sectors.clone());
        let start = if first.is_present {
            sectors.start
        } else {
            first.end
        };
        let own = start..sectors.end;
        (!own.is_empty()).then(|| start..self.map.stretch(own).end)
    }

    /// Returns the layers between the overlay and the base.
    #[must_use]
    pub fn layers(&self) -> &Layers {
        &self.layers
    }

    /// Replaces the layers with others that have the same content, such as merged ones. The file of
    /// the overlay stays unchanged, because it contains only the ID of the content below it.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the layers have another content.
    pub fn replace_layers(&mut self, layers: Layers) -> Result<(), OverlayError> {
        if layers.id() != self.layers.id() {
            return Err(OverlayError::OtherLayers);
        }
        self.layers = layers;
        Ok(())
    }

    /// Returns whether the overlay contains no sectors. The disk then has the same contents without
    /// it.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Returns the layers for a new overlay on top of this one. The caller must freeze this overlay
    /// before the first write to the new one, and must not insert further sectors.
    ///
    /// # Errors
    ///
    /// Fails if the disk would have too many layers.
    pub fn to_layers(&self) -> Result<Layers, OverlayError> {
        let mut layers = self.layers.clone();
        layers.push(Layer {
            id: self.size.identity().id,
            layout: self.size.layout(),
            map: self.map.clone(),
        })?;
        Ok(layers)
    }

    /// Marks the overlay as being frozen, without waiting for the storage. The overlay becomes a
    /// layer in [`Self::finish_freeze`], which another process can call.
    ///
    /// # Errors
    ///
    /// Fails if the header cannot be written. The guest can then continue to use the overlay.
    pub fn begin_freeze(&self, file: &File) -> io::Result<()> {
        let begun = self.size.write_header(file, State::Freezing);
        begun.inspect_err(|_| {
            // If this write fails too, Kiln rejects the overlay when it is opened again. No data is
            // lost.
            let _ = self.size.write_header(file, State::Writable);
        })
    }

    /// Makes all inserted sectors durable, and marks the overlay as a layer. Overlays on top must
    /// not be committed before this function returns.
    ///
    /// If the host crashes earlier, only writes without a completed flush can be lost.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be written or synced. Overlays on top can then never be committed.
    pub fn finish_freeze(&mut self, file: &File) -> io::Result<()> {
        self.freeze_in(file)
    }

    /// Implements [`Self::finish_freeze`] for any storage.
    fn freeze_in(&mut self, storage: &impl Storage) -> io::Result<()> {
        self.commit_to(storage)?;
        // The map is durable at this point, so readers of this state find a complete map.
        self.size.write_header(storage, State::Frozen)?;
        storage.sync()
    }

    /// Returns the size of the disk. It can grow while a device uses the overlay.
    #[must_use]
    pub fn size(&self) -> &OverlaySize {
        &self.size
    }

    /// Returns the position of the data of a sector in the file of its location, unless no file
    /// contains the sector. Within one file, consecutive sectors have consecutive positions.
    #[must_use]
    pub fn data_position(&self, place: Place, sector: u64) -> Option<u64> {
        match place {
            Place::Overlay => Some(self.size.layout().data_position(sector)),
            place => self.layers.data_position(place, sector),
        }
    }

    /// Records that the data of these sectors was written to the overlay. Later reads use this
    /// data. Sectors beyond the end of the disk are ignored.
    pub fn insert(&mut self, sectors: Range<u64>) {
        let sectors = sectors.start..sectors.end.min(self.size.sector_count());
        self.track(sectors.clone());
        self.map.insert(sectors);
    }

    /// Records that the data of these sectors may have changed, for the next snapshot and for a
    /// transfer.
    fn track(&mut self, sectors: Range<u64>) {
        if let Some(changes) = &mut self.changes {
            changes.sectors.insert(sectors.clone());
        }
        self.write_log.insert(sectors);
    }

    /// Returns whether the map has changes that are neither in the file nor in the active commit.
    #[must_use]
    pub fn has_changes(&self) -> bool {
        self.map.has_changes()
    }

    /// Begins a commit of all sectors inserted so far. The caller executes the steps that
    /// [`Self::next_step`] returns. If a commit is active already, this function has no effect, and
    /// the active commit may not include all sectors. The caller therefore has to complete the
    /// active commit first.
    ///
    /// # Errors
    ///
    /// Fails if a previous sync failed.
    pub fn begin_commit(&mut self) -> Result<(), SyncFailed> {
        self.committer.begin(&mut self.map)
    }

    /// Returns the next step of the commit that can start now. Up to
    /// [`MAX_STEPS`](crate::MAX_STEPS) steps can run concurrently. If the result is `None`, a step
    /// in progress has to end first.
    pub fn next_step(&mut self) -> Option<Step> {
        self.committer.next_step()
    }

    /// Records the result of a step. Returns the result of the commit after its last step.
    pub fn end_step(&mut self, outcome: StepOutcome) -> Option<CommitOutcome> {
        self.committer.end_step(&mut self.map, outcome)
    }

    /// Ends an active commit as failed. No step may be in progress.
    pub fn abandon_commit(&mut self) {
        self.committer.abandon(&mut self.map);
    }

    /// Makes all inserted sectors durable, and waits for the storage.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be written or synced, or if a previous sync failed.
    pub fn commit(&mut self, file: &File) -> io::Result<()> {
        self.commit_to(file)
    }

    /// Implements [`Self::commit`] for any storage.
    fn commit_to(&mut self, storage: &impl Storage) -> io::Result<()> {
        self.abandon_commit();
        self.begin_commit().map_err(io::Error::other)?;
        while let Some(step) = self.next_step() {
            let result = match &step {
                Step::Sync => storage.sync(),
                Step::WritePage { position, page } => storage.write(page.as_bytes(), *position),
            };
            let outcome = match result {
                Ok(()) => StepOutcome::Done,
                Err(_) => StepOutcome::Failed,
            };
            self.end_step(outcome);
            result?;
        }
        Ok(())
    }
}

/// The error for a file without the data of its sectors.
const TRUNCATED: OverlayError = OverlayError::Damaged {
    problem: "its file is truncated",
};

/// Creates an empty overlay in a file. The header becomes durable with the first commit, because
/// there is no data to lose before.
fn create(file: &File, layout: Layout, layers: &Layers) -> Result<OverlaySize, OverlayError> {
    let identity = Identity {
        base_sector_count: layers.base_sector_count(),
        id: ContentId::random()?,
        below: layers.id(),
    };
    let size = OverlaySize::new(layout, identity);
    file.set_len(layout.file_size())?;
    size.write_header(file, State::Writable)?;
    Ok(size)
}

/// Reads the header and the map of an overlay. `new` is the layout of a new overlay. Returns `None`
/// if the host crashed before the header became durable.
fn read(
    file: &File,
    new: &Layout,
    layers: &Layers,
) -> Result<Option<(OverlaySize, SectorMap)>, OverlayError> {
    let header = read_header(file)?;
    if header.is_blank() && file.metadata()?.len() == new.file_size() {
        // Other files can begin with zeros too, but are unlikely to have this size and an empty
        // map.
        let map = read_map(file, new)?;
        return map
            .is_empty()
            .then_some(None)
            .ok_or(OverlayError::NotAnOverlay);
    }
    let (layout, identity) = header.check()?;
    layers.check_base(&identity)?;
    match header.state()? {
        State::Writable => {}
        State::Frozen | State::Freezing => return Err(OverlayError::Frozen),
        State::Incomplete => return Err(OverlayError::Incomplete),
    }
    layers.check_below(&layout, &identity)?;
    let map = read_map(file, &layout)?;
    Ok(Some((OverlaySize::new(layout, identity), map)))
}

/// Reads the header, without validation.
pub(crate) fn read_header(file: &File) -> Result<Header, OverlayError> {
    let mut header = Header::blank();
    kiln_direct_io::read_exact_at(file, header.as_mut_bytes(), 0).map_err(|error| {
        match error.kind() {
            io::ErrorKind::UnexpectedEof => OverlayError::NotAnOverlay,
            _ => OverlayError::Access(error),
        }
    })?;
    Ok(header)
}

/// Reads and validates the map.
///
/// The map needs at most 1/4096 of the size of the disk as memory, which is 256 MiB for 1 TiB. The
/// size of the file gives no better limit, because a file system can compress the map, or store
/// several identical blocks only once. The space between the map and the data can be much larger
/// than the map, so the first sector beyond the end of the disk ends the read.
pub(crate) fn read_map(file: &File, layout: &Layout) -> Result<SectorMap, OverlayError> {
    let mut map = SectorMap::default();
    let mut next = 0;
    // The disk can use direct I/O, which requires aligned memory.
    let mut buffer = AlignedBuffer::with_room_for(size_of::<MapPage>());
    while let Some(index) = next_page(file, layout, next)? {
        let mut page = SectorMap::empty_page();
        let read = buffer.read(file, Layout::page_position(index), size_of::<MapPage>());
        let read = read.map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => TRUNCATED,
            _ => OverlayError::Access(error),
        })?;
        page.as_mut_bytes().copy_from_slice(read);
        map.add_page(index, Arc::new(page));
        if map.end() > layout.sector_count() {
            return Err(OverlayError::Damaged {
                problem: "it contains sectors beyond the end of the disk",
            });
        }
        next = index.saturating_add(1);
    }
    let end = map.end();
    // After a crash of the host, the file can be shorter than usual, but it contains these sectors.
    if end > 0 && file.metadata()?.len() < layout.data_position(end) {
        return Err(TRUNCATED);
    }
    Ok(map)
}

/// Returns the index of the next map page that is not a hole in the file, starting at `index`.
fn next_page(file: &File, layout: &Layout, index: u64) -> Result<Option<u64>, OverlayError> {
    match seek(file, SeekFrom::Data(Layout::page_position(index))) {
        Ok(position) => Ok(layout.page_at(position)),
        Err(Errno::NXIO) => Ok(None),
        Err(error) => Err(OverlayError::Access(error.into())),
    }
}

#[cfg(test)]
mod crashes;
#[cfg(test)]
mod tests;
