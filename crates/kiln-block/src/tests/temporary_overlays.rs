//! Tests of overlays that are deleted with their VM.

use std::os::unix::fs::MetadataExt;

use super::overlays::{read_all, write};
use super::*;

/// A directory beside an image, which is deleted with it.
pub(super) struct Directory(PathBuf);

impl Directory {
    pub(super) fn new(image: &Image) -> Self {
        let path = image.0.with_extension("directory");
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    pub(super) fn new_overlay(&self) -> NewOverlay {
        NewOverlay::create_temporary(&self.0).unwrap()
    }

    pub(super) fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn file_count(&self) -> usize {
        fs::read_dir(&self.0).unwrap().count()
    }
}

pub(super) fn start(disk: Disk, features: u64) -> Guest {
    let worker = Arc::new(Worker::start("test").unwrap());
    Guest::start(
        Block::new(
            vec![worker],
            disk,
            IoMethod::IoUring,
            rings(),
            RateLimits::default(),
        )
        .unwrap(),
        features,
    )
}

/// Starts a guest that writes to a temporary overlay.
pub(super) fn start_temporary(image: &Image, directory: &Directory, features: u64) -> Guest {
    let disk = image.open(ImageAccess::ReadOnly).unwrap();
    let disk = disk.with_new_overlay(directory.new_overlay(), &[], &[]);
    start(disk.unwrap(), features)
}

/// Returns the initial content of the disk with another value in some sectors.
pub(super) fn content_with(sectors: &[usize], value: u8) -> Vec<u8> {
    let mut content = content();
    for sector in sectors {
        content[sector * SECTOR..(sector + 1) * SECTOR].fill(value);
    }
    content
}

#[test]
fn a_temporary_overlay_leaves_no_file() {
    let image = Image::new();
    let directory = Directory::new(&image);
    // Without the flush feature, every write to a persistent overlay is durable.
    for features in [FEATURE_FLUSH, 0] {
        let mut guest = start_temporary(&image, &directory, features);
        assert_eq!(directory.file_count(), 0);
        write(&mut guest, 1, 0xaa);
        assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));
        assert!(read_all(&mut guest) == content_with(&[1], 0xaa));
        // The map of a temporary overlay is never written.
        let storage = guest.device.storage();
        let overlay = File::from(
            storage
                .disk
                .overlay()
                .unwrap()
                .readable()
                .try_clone_to_owned()
                .unwrap(),
        );
        assert_eq!(overlay.metadata().unwrap().nlink(), 0);
        let mut map = [0xff; 4096];
        overlay.read_exact_at(&mut map, 4096).unwrap();
        assert_eq!(map, [0; 4096]);
        assert!(!guest.device.disk_writer().has_changes());
    }
    assert!(fs::read(&image.0).unwrap() == content());
    let mut guest = start_temporary(&image, &directory, FEATURE_FLUSH);
    assert!(read_all(&mut guest) == content());
}

#[test]
fn a_temporary_overlay_can_be_a_layer_of_a_child() {
    let image = Image::new();
    let directory = Directory::new(&image);
    let mut parent = start_temporary(&image, &directory, FEATURE_FLUSH);
    write(&mut parent, 1, 0xaa);
    let queues = parent.stop();
    // A persistent overlay would lack its layer at the next start.
    let kept = || NewOverlay::create(&image.new_overlay("child")).unwrap();
    let refused = parent.device.freeze_overlay(kept()).unwrap_err();
    assert!(matches!(refused, DiskError::KeptOnTemporary), "{refused}");
    let outcome = parent
        .device
        .freeze_overlay(directory.new_overlay())
        .unwrap();
    assert!(
        matches!(outcome, FreezeOutcome::Frozen { settler: None }),
        "{outcome:?}"
    );
    let child = parent.device.share_disk(Some(directory.new_overlay()));
    let mut child = start(child.unwrap(), FEATURE_FLUSH);
    parent.resume(queues);
    write(&mut parent, 2, 0xaa);
    assert_eq!(ask(&mut parent, FLUSH, 0, 0, 0), (DONE, 1));
    assert!(read_all(&mut parent) == content_with(&[1, 2], 0xaa));
    drop(parent);
    write(&mut child, 3, 0xaa);
    assert!(read_all(&mut child) == content_with(&[1, 3], 0xaa));
}

/// Adds a layer below a new temporary overlay.
fn freeze(guest: &mut Guest, directory: &Directory) {
    let queues = guest.stop();
    let outcome = guest.device.freeze_overlay(directory.new_overlay());
    assert!(matches!(outcome, Ok(FreezeOutcome::Frozen { .. })));
    guest.resume(queues);
}

/// Writes the layers without a path to a new file, and returns their number.
fn merge_unlisted(guest: &mut Guest, merged: &Path) -> usize {
    let queues = guest.stop();
    let layers = guest.device.unlisted_layers().unwrap();
    guest.resume(queues);
    let file = File::create_new(merged).unwrap();
    let error = layers.merge_into(&file, || false).unwrap_err();
    assert!(matches!(error, DiskError::Overlay(_)), "{error}");
    file.set_len(0).unwrap();
    layers.merge_into(&file, || true).unwrap();
    layers.count()
}

/// Replaces the lowest layers with the one in this file.
fn use_merged(guest: &mut Guest, count: usize, merged: &Path) {
    let queues = guest.stop();
    let file = File::open(merged).unwrap();
    guest.device.use_merged_layer(count, file).unwrap();
    guest.resume(queues);
}

#[test]
fn layers_without_a_path_can_be_merged() {
    let image = Image::new();
    let directory = Directory::new(&image);
    let mut guest = start_temporary(&image, &directory, FEATURE_FLUSH);
    for sector in 1..=16 {
        write(&mut guest, sector, 0xaa);
        freeze(&mut guest, &directory);
    }
    write(&mut guest, 17, 0xaa);
    let queues = guest.stop();
    let refused = guest.device.freeze_overlay(directory.new_overlay());
    assert!(matches!(refused, Err(DiskError::Overlay(_))));
    let layers = guest.device.unlisted_layers().unwrap();
    assert_eq!((layers.listed_count(), layers.count()), (0, 16));
    guest.resume(queues);

    let first = directory.file("first");
    assert_eq!(merge_unlisted(&mut guest, &first), 16);
    use_merged(&mut guest, 16, &first);
    let sectors: Vec<_> = (1..=17).collect();
    assert!(read_all(&mut guest) == content_with(&sectors, 0xaa));

    // The spec contains the merged layer from now on, and the next merge starts with it.
    freeze(&mut guest, &directory);
    write(&mut guest, 18, 0xaa);
    let above = directory.file("above");
    assert_eq!(merge_unlisted(&mut guest, &above), 1);
    let second = directory.file("second");
    merge_layers(&[first, above], &second, || true).unwrap();
    use_merged(&mut guest, 2, &second);
    let sectors: Vec<_> = (1..=18).collect();
    assert!(read_all(&mut guest) == content_with(&sectors, 0xaa));
    let queues = guest.stop();
    let layers = guest.device.unlisted_layers().unwrap();
    assert_eq!((layers.listed_count(), layers.count()), (1, 0));
    guest.resume(queues);
}

#[test]
fn a_child_can_have_a_temporary_overlay_on_a_persistent_layer() {
    let image = Image::new();
    let directory = Directory::new(&image);
    let mut parent = image.start_overlaid(FEATURE_FLUSH);
    write(&mut parent, 1, 0xaa);
    let queues = parent.stop();
    let new = NewOverlay::create(&image.new_overlay("parent")).unwrap();
    let outcome = parent.device.freeze_overlay(new).unwrap();
    let child = parent.device.share_disk(Some(directory.new_overlay()));
    let mut child = start(child.unwrap(), FEATURE_FLUSH);
    parent.resume(queues);
    write(&mut child, 2, 0xaa);
    // A flush does not wait for the layer, which is not durable yet.
    assert_eq!(ask(&mut child, FLUSH, 0, 0, 0), (DONE, 1));
    assert!(read_all(&mut child) == content_with(&[1, 2], 0xaa));

    // A snapshot does, also if the child has frozen its own overlay since.
    let layers = child.device.layer_writer();
    freeze(&mut child, &directory);
    for layers in [layers, child.device.layer_writer()] {
        assert!(layers.has_changes());
    }
    drop(outcome);
    let layers = child.device.layer_writer();
    layers.write(|| true).unwrap_err();
}
