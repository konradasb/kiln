//! A small disk with a real overlay, and the contents of a snapshot with such a disk.

use kiln_overlay::{
    Layers, MAX_LAYERS, Overlay, Place, SECTOR_SIZE, SavedPart, SnapshotBasis, SnapshotLayer,
    WhenNew,
};

use super::*;
use crate::machine::open_restored_disk;

/// The number of sectors of the disk.
pub(super) const SECTORS: usize = 8;

/// The ID of the disk.
pub(super) const DISK: &str = "disk0";

/// The values of all pages and sectors.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Values {
    /// The pages.
    pub(super) pages: [u8; PAGES],
    /// The sectors.
    pub(super) sectors: [u8; SECTORS],
}

/// A disk with a temporary overlay.
pub(super) struct TestDisk {
    /// The file of the overlay.
    file: File,
    /// The overlay.
    pub(super) overlay: Overlay,
    /// The files of the layers.
    layers: Vec<File>,
}

impl TestDisk {
    /// Creates a disk on top of these layers.
    pub(super) fn on_top(layers: Vec<File>) -> Self {
        let count = u64::try_from(SECTORS).unwrap();
        let below = Layers::open(&layers, count).unwrap();
        let file = kiln_test_files::unlinked_file(b"");
        let overlay = Overlay::open(&file, count, below, WhenNew::Create).unwrap();
        Self {
            file,
            overlay,
            layers,
        }
    }

    pub(super) fn write(&mut self, sector: usize, value: u8) {
        let sector = u64::try_from(sector).unwrap();
        let position = self.overlay.data_position(Place::Overlay, sector).unwrap();
        self.file.write_all_at(&[value; 512], position).unwrap();
        self.overlay.insert(sector..sector + 1);
    }

    /// Increases the size of the disk.
    pub(super) fn grow(&self, sectors: usize) {
        let sectors = u64::try_from(sectors).unwrap();
        self.overlay.size().grow(sectors, &self.file).unwrap();
    }

    /// Returns the value of each sector. The base contains zeros.
    pub(super) fn sectors(&self) -> [u8; SECTORS] {
        array::from_fn(|sector| {
            let sector = u64::try_from(sector).unwrap();
            let place = self.overlay.run(sector..sector + 1).place;
            let file = match place {
                Place::Base | Place::BeyondBase => return 0,
                Place::Layer(number) => &self.layers[number],
                Place::Overlay => &self.file,
            };
            let mut data = [0; 512];
            let position = self.overlay.data_position(place, sector).unwrap();
            file.read_exact_at(&mut data, position).unwrap();
            assert!(data.iter().all(|byte| *byte == data[0]));
            data[0]
        })
    }

    /// Saves the disk and these pages in a snapshot like [`Snapshots::save`].
    pub(super) fn save_in(
        &mut self,
        snapshots: &Snapshots,
        number: u8,
        parent: Option<u8>,
        pages: [Option<u8>; PAGES],
    ) -> PathBuf {
        let basis = match parent {
            Some(_) => SnapshotBasis::LastSnapshot,
            None => SnapshotBasis::ListedLayers,
        };
        let layer = self.overlay.snapshot_layer(0, basis).unwrap();
        let contents = match layer.part() {
            SavedPart::Full => DiskContents::Full,
            SavedPart::Changes => DiskContents::Changes,
            SavedPart::Nothing => DiskContents::Unchanged,
        };
        let disk = SavedDisk {
            id: DISK.to_owned(),
            contents,
        };
        let identity = DiskIdentity::new(DISK, layer.content_id());
        let path = snapshots.save_with_disks(number, parent, pages, vec![disk], &[identity]);
        let file = File::create_new(path.join(SavedDisk::file_name(DISK))).unwrap();
        if contents != DiskContents::Unchanged {
            self.write_layer(&layer, &file);
        }
        self.overlay.set_changes(Some(layer.changes_afterwards()));
        path
    }

    /// Writes the layer of a snapshot.
    fn write_layer(&self, layer: &SnapshotLayer, target: &File) {
        let mut next = 0;
        while let Some(piece) = layer.contents().next_piece(next) {
            let source = match piece.place {
                Place::Base | Place::BeyondBase => panic!("{piece:?} is in no overlay"),
                Place::Layer(number) => &self.layers[number],
                Place::Overlay => &self.file,
            };
            next = piece.sectors.end;
            for sector in piece.sectors {
                let position = layer.contents().source_position(piece.place, sector);
                let mut data = vec![0; usize::try_from(SECTOR_SIZE).unwrap()];
                source.read_exact_at(&mut data, position.unwrap()).unwrap();
                let position = layer.data_position(sector);
                target.write_all_at(&data, position).unwrap();
            }
        }
        layer.complete(target).unwrap();
    }

    /// Freezes the overlay, and continues with a new one.
    pub(super) fn fork(&mut self) {
        if self.overlay.is_empty() || self.layers.len() >= MAX_LAYERS {
            return;
        }
        self.overlay.finish_freeze(&self.file).unwrap();
        let changes = self.overlay.changes().cloned();
        let mut layers = std::mem::take(&mut self.layers);
        layers.push(self.file.try_clone().unwrap());
        *self = Self::on_top(layers);
        self.overlay.set_changes(changes);
    }
}

/// Opens the files of a snapshot like a restore, and returns its contents and its disk.
pub(super) fn contents_of(
    path: &Path,
    parents: &[PathBuf],
) -> Result<(Values, TestDisk), SnapshotMergeError> {
    let directory = SavedDirectory::at(path);
    let read = read_state::<Value>(directory.read(STATE_FILE)?);
    let (description, state) = read.map_err(|source| RestoreError::State {
        path: directory.path_of(STATE_FILE),
        source,
    })?;
    let parents: Vec<_> = parents
        .iter()
        .map(|path| SavedDirectory::at(path))
        .collect();
    let chain = Chain::read(&directory, &description, &parents)?;
    let memory = chain.open_memory()?;
    let mut pages = [0; PAGES];
    for (page, value) in (0..).zip(&mut pages) {
        let positions = page * PAGE_SIZE..(page + 1) * PAGE_SIZE;
        for (file, part) in memory.parts(positions) {
            let mut byte = [0];
            file.read_exact_at(&mut byte, part.start).unwrap();
            *value = byte[0];
        }
    }
    let layers = chain.disk_layers(DISK)?.files;
    let identities = state.get("disk_identities").cloned().unwrap_or(json!([]));
    check_layers(&layers, serde_json::from_value(identities).unwrap())?;
    let layers = layers.iter().map(|path| File::open(path).unwrap());
    let disk = TestDisk::on_top(layers.collect());
    let sectors = disk.sectors();
    Ok((Values { pages, sectors }, disk))
}

/// Opens the layers of a snapshot for a restored VM.
fn check_layers(layers: &[PathBuf], identities: Vec<DiskIdentity>) -> Result<(), RestoreError> {
    let directory = TestDirectory::new("restored-disk");
    let base = directory.join("base");
    fs::write(&base, [0; 512 * SECTORS]).unwrap();
    let spec = json!({ "id": DISK, "path": base, "temporary_overlay": &*directory });
    let spec = serde_json::from_value(spec).unwrap();
    let disks = [(DISK.to_owned(), layers.to_vec())].into_iter().collect();
    open_restored_disk(&spec, disks, identities)?;
    Ok(())
}
